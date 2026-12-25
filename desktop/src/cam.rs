//! This device's camera, sent to the host while the stream runs (docs/stream-protocol.md, Camera):
//! the camera chosen in Settings or the stream bar, or the first found when none is. It is read
//! through SDL (Media Foundation on Windows, AVFoundation on macOS), DirectShow for Windows' virtual
//! cameras, which Media Foundation never lists, or GStreamer's V4L2 source on Linux. Pictures are
//! cropped to 16:9, scaled to 1280x720 (1920x1080 when chosen in Settings and the host can) and sent
//! as JPEG or H.264, up to 30 a second.
#[cfg(not(target_os = "linux"))]
use sdl3_sys::{camera::*, init::*, pixels::*, surface::*};
use secpar_stream::camera::{Pace, Step, STEPS};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[cfg(windows)]
mod dshow;

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// A camera that is open and allowed gives its first picture well within this.
const FIRST_PICTURE: Duration = Duration::from_secs(10);
/// No picture for this long from a camera that was sending: it is gone.
const STALLED: Duration = Duration::from_secs(5);
/// How long a camera that stopped (unplugged, its app restarted) is waited for.
const COME_BACK: Duration = Duration::from_secs(15);
const NO_CAMERA: &str = "No camera found on this device";

/// One camera at a time: the next capture waits until the one before it has let go.
static ONE: Mutex<()> = Mutex::new(());

/// The running camera. Dropping it stops capture and ends the frame feed. Closing a camera can take
/// a second, so that is not waited for here: the stream's window would stand still meanwhile.
pub struct Capture {
    stop: Arc<AtomicBool>,
    problem: Arc<Mutex<Option<String>>>,
}

impl Capture {
    /// Starts capturing into `feed`: (frame number, `captureUs` u64 then JPEG or H.264). `height`: of
    /// the host's camera, 720 or 1080. Problems (no camera, permission denied) show up in
    /// [Capture::problem] and capture stops.
    pub fn start(feed: mpsc::Sender<(u32, Vec<u8>)>, source: String, height: u32) -> Capture {
        let mut out = Out::new(feed);
        if height == 1080 {
            out.size = (1920, 1080);
        }
        out.stream = true;
        Self::with(out, source)
    }

    /// The same for looking at it here: always small JPEGs.
    pub fn test(feed: mpsc::Sender<(u32, Vec<u8>)>, source: String) -> Capture {
        Self::with(Out::new(feed), source)
    }

    fn with(mut out: Out, source: String) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let problem = Arc::new(Mutex::new(None));
        let (halt, tell) = (stop.clone(), problem.clone());
        let started = std::thread::Builder::new().name("secpar-cam".into()).spawn(move || {
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(target_os = "macos")]
            let allowed = crate::allowed::ask(crate::allowed::Device::Camera, || halt.load(Ordering::Relaxed) || out.feed.is_closed());
            #[cfg(not(target_os = "macos"))]
            let allowed = Ok(true);
            let sent = allowed.and_then(|go| if go { keep_sending(&mut out, &source, &halt, run) } else { Ok(()) });
            if let Err(error) = sent {
                secpar_client::connlog::note("cam", "client", &error, 0);
                *tell.lock().unwrap() = Some(error);
            }
        });
        if started.is_err() {
            *problem.lock().unwrap() = Some("The camera could not start".into());
        }
        Capture { stop, problem }
    }

    /// Why the camera stopped, once it has.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap().clone()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Where one capture's pictures go: numbered, evenly spaced, as big as the way up allows.
struct Out {
    feed: mpsc::Sender<(u32, Vec<u8>)>,
    started: Instant,
    number: u32,
    pace: Pace,
    last: Option<Instant>,
    /// What the host's camera takes.
    size: (u32, u32),
    /// Follows the stream's step and format; a test here does not.
    stream: bool,
    video: Video,
    /// The camera that was opened, so that one which stops is not replaced by another.
    camera: String,
    /// For the log: since when, pictures sent, bytes, pictures the network had no room for.
    log: (Instant, u32, usize, u32),
}

impl Out {
    fn new(feed: mpsc::Sender<(u32, Vec<u8>)>) -> Out {
        let now = Instant::now();
        Out { feed, started: now, number: 0, pace: Pace::default(), last: None, size: (WIDTH, HEIGHT), stream: false, video: Video::default(), camera: String::new(), log: (now, 0, 0, 0) }
    }

    /// Whether the picture that is here now goes out.
    fn due(&mut self) -> bool {
        let (step, video) = self.step();
        self.pace.due(Instant::now(), if video { step.video_fps } else { step.fps })
    }

    fn step(&self) -> (Step, bool) {
        if !self.stream {
            return (STEPS[2], false);
        }
        let (step, video) = secpar_client::camera::step();
        (step, video && !self.video.failed)
    }

    /// Sends one RGB picture of [Out::size]. False once nobody takes them any more.
    fn send(&mut self, picture: &image::RgbImage) -> Result<bool, String> {
        let (step, video) = self.step();
        if self.last.is_none() {
            secpar_client::connlog::note("cam", "client", "first picture", 0);
        }
        self.last = Some(Instant::now());
        if self.feed.is_closed() {
            return Ok(false);
        }
        // No room for it: with H.264 it must not be made at all, as the next one would need it.
        if self.feed.capacity() == 0 {
            self.log.3 += 1;
            return Ok(true);
        }
        let mut packet = Vec::with_capacity(128 * 1024);
        packet.extend_from_slice(&(self.started.elapsed().as_micros() as u64).to_be_bytes());
        let mut done = false;
        if video {
            match self.video.encode(picture, step) {
                Ok(Some(data)) => {
                    packet.extend_from_slice(&data);
                    done = true;
                }
                Ok(None) => return Ok(true),
                // This one and the rest go as JPEG.
                Err(e) => {
                    secpar_client::connlog::note("cam", "client", &e, 0);
                    self.video.failed = true;
                }
            }
        }
        if !done {
            encode(picture, step.quality, &mut packet)?;
        }
        let bytes = packet.len();
        match self.feed.try_send((self.number, packet)) {
            Ok(()) => {
                self.number = self.number.wrapping_add(1);
                self.log.1 += 1;
                self.log.2 += bytes;
            }
            // The network is behind: this frame is skipped, the next one goes.
            Err(mpsc::error::TrySendError::Full(_)) => self.log.3 += 1,
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(false),
        }
        let seconds = self.log.0.elapsed().as_secs_f32();
        if seconds >= 30. {
            let (_, sent, bytes, skipped) = std::mem::replace(&mut self.log, (Instant::now(), 0, 0, 0));
            let what = if video { "H.264".into() } else { format!("quality {}", step.quality) };
            let line = format!("{}p, {:.1} fps, {:.1} Mbps, {what}, {skipped} skipped", self.size.1, sent as f32 / seconds, bytes as f32 * 8. / seconds / 1e6);
            secpar_client::connlog::note("cam", "client", &line, 0);
        }
        Ok(true)
    }
}

/// The camera as H.264.
#[derive(Default)]
struct Video {
    encoder: Option<(secpar_cam264::Encoder, Step)>,
    failed: bool,
}

impl Video {
    /// None: left out to stay within the bitrate.
    fn encode(&mut self, picture: &image::RgbImage, step: Step) -> Result<Option<Vec<u8>>, String> {
        let (w, h) = (picture.width() as usize, picture.height() as usize);
        let planes = secpar_cam264::Planes::from_rgb(picture.as_raw(), w, h).ok_or("The camera picture could not be encoded")?;
        // Always taken, so that an old request makes no second full picture.
        let full = secpar_client::camera::full_asked();
        if self.encoder.as_ref().is_none_or(|(_, s)| *s != step) {
            self.encoder = Some((secpar_cam264::Encoder::new(w, h, step.video_fps, step.kbps(h as u32))?, step));
        } else if full {
            self.encoder.as_mut().unwrap().0.full_picture();
        }
        self.encoder.as_mut().unwrap().0.encode(&planes)
    }
}

/// For a picture that came and could not be read: an error once that is all the camera gives.
fn unread(out: &Out, opened: Instant) -> Result<(), String> {
    silent(out, opened).map_or(Ok(()), Err)
}

/// Why no picture has come, `opened` being when the camera could first give one.
fn silent(out: &Out, opened: Instant) -> Option<String> {
    match out.last.filter(|t| *t > opened) {
        None if opened.elapsed() > FIRST_PICTURE => Some("The camera sent no picture".into()),
        Some(last) if last.elapsed() > STALLED => Some("The camera stopped".into()),
        _ => None,
    }
}

type Run = fn(&mut Out, &str, &AtomicBool) -> Result<(), String>;

/// Captures until `stop`. A camera that worked and then stopped is opened again as soon as it is
/// back: unplugged and plugged in, or a virtual one whose app restarted.
fn keep_sending(out: &mut Out, source: &str, stop: &AtomicBool, run: Run) -> Result<(), String> {
    let mut source = source.to_string();
    let mut gone: Option<(Instant, Option<Instant>)> = None;
    loop {
        let Err(error) = run(out, &source, stop) else { return Ok(()) };
        let Some(last) = out.last else { return Err(error) };
        let since = match gone {
            // It gave pictures since: a new stop.
            Some((since, seen)) if seen == Some(last) => since,
            _ => {
                secpar_client::connlog::note("cam", "client", &format!("{error}; waiting for {}", out.camera), 0);
                Instant::now()
            }
        };
        gone = Some((since, Some(last)));
        if since.elapsed() > COME_BACK {
            return Err("The camera stopped".into());
        }
        source.clone_from(&out.camera);
        for _ in 0..10 {
            if stop.load(Ordering::Relaxed) || out.feed.is_closed() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `source` in `names`, or the first one when none is chosen. A chosen camera that is not here is
/// never replaced: with a virtual camera picked, the built-in one must not come on by itself.
fn choose(names: &[String], source: &str) -> Result<usize, String> {
    if source.is_empty() {
        return if names.is_empty() { Err(NO_CAMERA.into()) } else { Ok(0) };
    }
    names.iter().position(|n| n == source).ok_or_else(|| format!("{source} not found"))
}

/// Which list a camera comes from, and its place there.
#[cfg_attr(target_os = "linux", allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Sdl(usize),
    DirectShow(usize),
}

/// One list of the cameras SDL sees and the ones only DirectShow has. Names that repeat get a
/// number. DirectShow lists nearly all of SDL's again under the same names, so there only what goes
/// beyond SDL's count of a name is another camera.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn combine(sdl: &[String], direct: &[String]) -> Vec<(String, Found)> {
    let mut out: Vec<(String, Found)> = Vec::new();
    let mut add = |name: &str, from| {
        let mut label = name.to_string();
        let mut n = 1;
        while out.iter().any(|(l, _)| *l == label) {
            n += 1;
            label = format!("{name} {n}");
        }
        out.push((label, from));
    };
    for (i, name) in sdl.iter().enumerate() {
        add(name, Found::Sdl(i));
    }
    for (i, name) in direct.iter().enumerate() {
        let before = direct[..i].iter().filter(|n| *n == name).count();
        if before >= sdl.iter().filter(|n| *n == name).count() {
            add(name, Found::DirectShow(i));
        }
    }
    out
}

/// The part of a `w` x `h` picture that is 16:9, centred.
pub(crate) fn crop(w: i32, h: i32) -> (i32, i32, i32, i32) {
    if w * 9 > h * 16 {
        let cw = h * 16 / 9;
        ((w - cw) / 2, 0, cw, h)
    } else {
        let ch = w * 9 / 16;
        (0, (h - ch) / 2, w, ch)
    }
}

/// SDL's subsystem counting is not safe between threads, and Settings lists cameras on its own.
#[cfg(not(target_os = "linux"))]
static SDL: Mutex<()> = Mutex::new(());
#[cfg(not(target_os = "linux"))]
struct Sdl;
#[cfg(not(target_os = "linux"))]
impl Sdl {
    fn init() -> Result<Sdl, String> {
        let _turn = SDL.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: SDL counts subsystem users, so the gamepad thread's own use is unaffected.
        if unsafe { SDL_InitSubSystem(SDL_INIT_CAMERA) } {
            Ok(Sdl)
        } else {
            Err("The camera system could not start".into())
        }
    }
}
#[cfg(not(target_os = "linux"))]
impl Drop for Sdl {
    fn drop(&mut self) {
        let _turn = SDL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { SDL_QuitSubSystem(SDL_INIT_CAMERA) };
    }
}

#[cfg(not(target_os = "linux"))]
struct Camera(*mut SDL_Camera);
#[cfg(not(target_os = "linux"))]
impl Drop for Camera {
    fn drop(&mut self) {
        unsafe { SDL_CloseCamera(self.0) };
    }
}

#[cfg(not(target_os = "linux"))]
struct Surface(*mut SDL_Surface);
#[cfg(not(target_os = "linux"))]
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { SDL_DestroySurface(self.0) };
    }
}

/// The cameras SDL sees, by id and name. Secpar's own virtual camera (on a computer that also
/// hosts) is left out: sending it back would loop.
#[cfg(not(target_os = "linux"))]
fn listed() -> Vec<(SDL_CameraID, String)> {
    let mut out = Vec::new();
    // SAFETY: the id list is SDL's allocation, freed once read; names are SDL's own strings.
    unsafe {
        let mut count = 0;
        let ids = SDL_GetCameras(&mut count);
        if ids.is_null() {
            return out;
        }
        for &id in std::slice::from_raw_parts(ids, count.max(0) as usize) {
            let name = SDL_GetCameraName(id);
            let name = if name.is_null() { String::new() } else { std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned() };
            if !name.contains("Secpar Camera") {
                out.push((id, if name.is_empty() { "Camera".into() } else { name }));
            }
        }
        sdl3_sys::stdinc::SDL_free(ids.cast());
    }
    // SDL hands them out in no order; its ids count up in the system's.
    out.sort_by_key(|(id, _)| id.0);
    out
}

/// Every camera here with its name in the lists, and SDL's ids for [Found::Sdl].
#[cfg(not(target_os = "linux"))]
fn all() -> (Vec<(String, Found)>, Vec<SDL_CameraID>) {
    let (ids, names): (Vec<_>, Vec<_>) = listed().into_iter().unzip();
    #[cfg(windows)]
    let direct = dshow::cameras();
    #[cfg(not(windows))]
    let direct = Vec::new();
    (combine(&names, &direct), ids)
}

/// The cameras here, by name. On Windows, cameras only DirectShow has (OBS Virtual Camera, NVIDIA
/// Broadcast) follow the ones Media Foundation lists.
#[cfg(not(target_os = "linux"))]
pub fn cameras() -> Vec<String> {
    let _sdl = Sdl::init();
    all().0.into_iter().map(|(name, _)| name).collect()
}

#[cfg(not(target_os = "linux"))]
fn run(out: &mut Out, source: &str, stop: &AtomicBool) -> Result<(), String> {
    let sdl = Sdl::init();
    let (cameras, ids) = all();
    let names: Vec<String> = cameras.iter().map(|(n, _)| n.clone()).collect();
    let at = match (choose(&names, source), &sdl) {
        (Err(_), Err(broken)) if names.is_empty() => return Err(broken.clone()),
        (at, _) => at?,
    };
    out.camera.clone_from(&names[at]);
    match cameras[at].1 {
        Found::Sdl(i) => run_sdl(ids[i], out, stop),
        #[cfg(windows)]
        Found::DirectShow(i) => {
            drop(sdl);
            dshow::run(i, out, stop)
        }
        #[cfg(not(windows))]
        Found::DirectShow(_) => Err(NO_CAMERA.into()),
    }
}

/// The camera's own format that suits `size` best.
#[cfg(not(target_os = "linux"))]
fn native(id: SDL_CameraID, size: (u32, u32)) -> Option<SDL_CameraSpec> {
    // SAFETY: the list and what it points to are one allocation of SDL's, copied and then freed.
    let all: Vec<SDL_CameraSpec> = unsafe {
        let mut count = 0;
        let list = SDL_GetCameraSupportedFormats(id, &mut count);
        if list.is_null() {
            return None;
        }
        let all = std::slice::from_raw_parts(list, count.max(0) as usize).iter().map(|s| **s).collect();
        sdl3_sys::stdinc::SDL_free(list.cast());
        all
    };
    let formats: Vec<_> = all.iter().map(|s| (s.width, s.height, s.framerate_numerator as f32 / s.framerate_denominator.max(1) as f32)).collect();
    best(&formats, size).map(|i| all[i])
}

/// Which of (width, height, pictures a second) to open for `size`: the smallest whose 16:9 part
/// covers it, else the largest there is, then the rate nearest 30. The first of equal ones, as SDL
/// lists the best kind first.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn best(formats: &[(i32, i32, f32)], size: (u32, u32)) -> Option<usize> {
    let cost = |&(w, h, fps): &(i32, i32, f32)| {
        let (_, _, cw, ch) = crop(w, h);
        let short = cw < size.0 as i32 || ch < size.1 as i32;
        let part = cw as i64 * ch as i64;
        // Of sizes with the same middle, the one with least around it.
        (short, if short { -part } else { part }, w as i64 * h as i64, ((fps - 30.).abs() * 100.) as i64)
    };
    (0..formats.len()).filter(|i| formats[*i].0 > 0 && formats[*i].1 > 0).min_by_key(|i| cost(&formats[*i]))
}

#[cfg(not(target_os = "linux"))]
fn run_sdl(id: SDL_CameraID, out: &mut Out, stop: &AtomicBool) -> Result<(), String> {
    // SAFETY: every pointer SDL hands out is checked and released by its guard.
    let camera = unsafe {
        // One of the camera's own formats: SDL would stretch any other to the size asked for, a 4:3
        // picture too. Without a list SDL picks the nearest.
        let spec = native(id, out.size).unwrap_or(SDL_CameraSpec {
            format: SDL_PIXELFORMAT_UNKNOWN,
            colorspace: Default::default(),
            width: out.size.0 as i32,
            height: out.size.1 as i32,
            framerate_numerator: 30,
            framerate_denominator: 1,
        });
        let opened = SDL_OpenCamera(id, &spec);
        if opened.is_null() {
            let opened = SDL_OpenCamera(id, std::ptr::null());
            if opened.is_null() {
                return Err("The camera could not be opened".into());
            }
            Camera(opened)
        } else {
            Camera(opened)
        }
    };
    {
        // What the camera gives, so a log shows how far the camera got.
        let mut spec: SDL_CameraSpec = unsafe { std::mem::zeroed() };
        let name = unsafe { SDL_GetCameraName(SDL_GetCameraID(camera.0)) };
        let name = if name.is_null() { "camera".into() } else { unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned() };
        let text = if unsafe { SDL_GetCameraFormat(camera.0, &mut spec) } {
            format!("opened {name}: {}x{} format 0x{:08x} at {}/{} fps", spec.width, spec.height, spec.format.0 as u32, spec.framerate_numerator, spec.framerate_denominator.max(1))
        } else {
            format!("opened {name}")
        };
        secpar_client::connlog::note("cam", "client", &text, 0);
    }
    let mut opened = Instant::now();
    let mut black = None::<Instant>;
    while !stop.load(Ordering::Relaxed) {
        match unsafe { SDL_GetCameraPermissionState(camera.0) } {
            SDL_CAMERA_PERMISSION_STATE_DENIED => {
                return Err("This app may not use the camera. Allow it in the system's privacy settings.".into())
            }
            SDL_CAMERA_PERMISSION_STATE_APPROVED => {}
            _ => {
                // Waiting for the person to answer the system's question.
                std::thread::sleep(Duration::from_millis(100));
                opened = Instant::now();
                continue;
            }
        }
        let mut stamp = 0u64;
        let frame = unsafe { SDL_AcquireCameraFrame(camera.0, &mut stamp) };
        if frame.is_null() {
            if let Some(why) = silent(out, opened) {
                return Err(why);
            }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        // SAFETY: the frame stays valid until it is released just after.
        let rgb = if out.due() { unsafe { picture(frame, out.size) } } else { None };
        unsafe { SDL_ReleaseCameraFrame(camera.0, frame) };
        let Some(rgb) = rgb else {
            unread(out, opened)?;
            continue;
        };
        // SDL goes on with black pictures for a camera that was unplugged. One that is really black
        // (a scene in OBS) is still in the system's list.
        if rgb.as_raw().iter().any(|v| *v != 0) {
            black = None;
        } else if black.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(2) {
            black = None;
            #[cfg(windows)]
            if !dshow::cameras().iter().any(|n| out.camera.starts_with(n.as_str())) {
                return Err("The camera stopped".into());
            }
        }
        if !out.send(&rgb)? {
            return Ok(());
        }
    }
    Ok(())
}

/// One camera frame as the RGB picture that is sent, whatever the camera gives: NV12,
/// YUY2 or MJPG are first turned into plain RGB by SDL, then cropped and scaled here. SDL's own
/// blitters must never see a camera frame: they take YUV only partly, and an NV12 frame that is
/// already 1280x720 divides by zero inside SDL (the client closed the moment the camera came on).
#[cfg(not(target_os = "linux"))]
unsafe fn picture(frame: *mut SDL_Surface, size: (u32, u32)) -> Option<image::RgbImage> {
    let rgb = Surface(SDL_ConvertSurface(frame, SDL_PIXELFORMAT_RGB24));
    if rgb.0.is_null() {
        return None;
    }
    let (w, h, pitch) = ((*rgb.0).w, (*rgb.0).h, (*rgb.0).pitch as usize);
    if w < 1 || h < 1 || (*rgb.0).pixels.is_null() {
        return None;
    }
    let data = std::slice::from_raw_parts((*rgb.0).pixels as *const u8, pitch * h as usize);
    fit(w, h, pitch, data, size)
}

/// The middle 16:9 of a `w` x `h` RGB picture whose rows are `stride` bytes apart, scaled to `size`.
fn fit(w: i32, h: i32, stride: usize, data: &[u8], size: (u32, u32)) -> Option<image::RgbImage> {
    let (x, y, cw, ch) = crop(w, h);
    if cw < 1 || ch < 1 {
        return None;
    }
    let part = (x as usize, y as usize, cw as usize, ch as usize);
    let picture = secpar_stream::picture::scale(data, stride, part, size.0 as usize, size.1 as usize)?;
    image::RgbImage::from_raw(size.0, size.1, picture)
}

/// JPEG of one RGB picture, added to `packet`. Colour at half size (4:2:0), as
/// webcams and Android send it: a third smaller than with full colour.
fn encode(picture: &image::RgbImage, quality: u8, packet: &mut Vec<u8>) -> Result<(), String> {
    let mut encoder = jpeg_encoder::Encoder::new(packet, quality);
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
    encoder
        .encode(picture.as_raw(), picture.width() as u16, picture.height() as u16, jpeg_encoder::ColorType::Rgb)
        .map_err(|_| "The camera picture could not be encoded".to_string())
}

/// Whether the V4L2 device at `path` can be read as a camera. A device that can't be asked (busy, no
/// permission) stays in the list, so that opening it says why. A loopback device whose app is not
/// sending says it takes pictures instead of giving them; it stays too.
#[cfg(target_os = "linux")]
fn gives_pictures(path: &str) -> bool {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let Ok(file) = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open(path) else { return true };
    // struct v4l2_capability: driver[16], card[32], bus_info[32], version, capabilities, device_caps, reserved[3].
    let mut caps = [0u8; 104];
    const VIDIOC_QUERYCAP: u64 = 0x8068_5600;
    // SAFETY: the kernel writes the 104 bytes the request number says.
    if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_QUERYCAP as _, caps.as_mut_ptr()) } < 0 {
        return true;
    }
    captures(&caps)
}

#[cfg(target_os = "linux")]
fn captures(caps: &[u8; 104]) -> bool {
    let word = |at: usize| u32::from_ne_bytes(caps[at..at + 4].try_into().unwrap());
    let (all, device) = (word(84), word(88));
    let flags = if all & 0x8000_0000 != 0 { device } else { all };
    caps.starts_with(b"v4l2 loopback") || flags & (0x1 | 0x1000) != 0
}

/// The V4L2 cameras here: (device node, name). A webcam's extra nodes (metadata) and Secpar's own
/// loopback camera on a computer that also hosts are left out. Names that repeat get their node.
#[cfg(target_os = "linux")]
fn listed() -> Vec<(String, String)> {
    let Ok(dir) = std::fs::read_dir("/sys/class/video4linux") else { return Vec::new() };
    let mut found: Vec<(u32, String, String)> = dir
        .flatten()
        .filter_map(|e| {
            let node = e.file_name().to_string_lossy().into_owned();
            let number: u32 = node.strip_prefix("video")?.parse().ok()?;
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
            if read("index").parse::<u32>().unwrap_or(0) != 0 {
                return None;
            }
            let name = read("name");
            if name.contains("Secpar Camera") || raw(&name) {
                return None;
            }
            let path = format!("/dev/{node}");
            if !gives_pictures(&path) {
                return None;
            }
            Some((number, path, if name.is_empty() { "Camera".into() } else { name }))
        })
        .collect();
    found.sort();
    let names: Vec<String> = found.iter().map(|f| f.2.clone()).collect();
    found
        .into_iter()
        .map(|(_, path, name)| {
            let label = if names.iter().filter(|n| **n == name).count() > 1 { format!("{name} ({})", path.trim_start_matches("/dev/")) } else { name };
            (path, label)
        })
        .collect()
}

/// Nodes of Intel's laptop camera units (IPU3, 6 and 7). What they give is the sensor's raw data, a
/// dozen nodes for one camera; the camera itself comes through libcamera, see [programs].
#[cfg(target_os = "linux")]
fn raw(name: &str) -> bool {
    name.contains("ISYS Capture") || name.starts_with("ipu3-cio2") || name.starts_with("ipu3-imgu")
}

/// Cameras that PipeWire has and V4L2 doesn't: newer laptops' built-in ones, which need libcamera, and
/// programs that offer one. (GStreamer source, name.) `known`: the V4L2 cameras' numbers.
#[cfg(target_os = "linux")]
fn programs(known: &[u64]) -> Vec<(String, String)> {
    use gstreamer::prelude::*;
    let Some(provider) = gstreamer::init().ok().and_then(|_| gstreamer::DeviceProviderFactory::by_name("pipewiredeviceprovider")) else { return Vec::new() };
    let by_serial = gstreamer::ElementFactory::make("pipewiresrc").build().is_ok_and(|e| e.has_property("target-object"));
    let mut found: Vec<(String, String)> = provider
        .devices()
        .iter()
        .filter(|d| d.has_classes("Video/Source"))
        .filter_map(|d| {
            let about = d.properties()?;
            let get = |key: &str| about.value(key).ok().and_then(|v| v.transform::<String>().ok()?.get::<String>().ok()).unwrap_or_default();
            if get("device.api") == "v4l2" || !get("api.v4l2.path").is_empty() || shared(&get("device.devids"), known) {
                return None;
            }
            let name = d.display_name().to_string();
            if name.contains("Secpar Camera") {
                return None;
            }
            // Without the caps PipeWire doesn't take it for a camera: "target not found".
            let node = if by_serial { format!("target-object={}", get("object.serial")) } else { format!("path={}", get("object.id")) };
            let source = format!("pipewiresrc {node} ! video/x-raw;image/jpeg");
            Some((source, if name.is_empty() { "Camera".into() } else { name }))
        })
        .collect();
    found.sort_by(|a, b| a.1.cmp(&b.1));
    found
}

/// Whether PipeWire's list of a camera's device numbers has one of `known`: a webcam that both
/// V4L2 and libcamera show.
#[cfg(target_os = "linux")]
fn shared(ids: &str, known: &[u64]) -> bool {
    ids.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).any(|n: u64| known.contains(&n))
}

/// Every camera here: (GStreamer source, name), V4L2's first. Names that repeat get a number.
#[cfg(target_os = "linux")]
fn sources() -> Vec<(String, String)> {
    let nodes = listed();
    let known: Vec<u64> = nodes.iter().filter_map(|(path, _)| Some(std::os::unix::fs::MetadataExt::rdev(&std::fs::metadata(path).ok()?))).collect();
    numbered(nodes.into_iter().map(|(path, name)| (format!("v4l2src device={path}"), name)).chain(programs(&known)).collect())
}

#[cfg(target_os = "linux")]
fn numbered(cameras: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (source, name) in cameras {
        let mut label = name.clone();
        let mut n = 2;
        while out.iter().any(|o| o.1 == label) {
            label = format!("{name} {n}");
            n += 1;
        }
        out.push((source, label));
    }
    out
}

/// The cameras here, by name.
#[cfg(target_os = "linux")]
pub fn cameras() -> Vec<String> {
    sources().into_iter().map(|(_, name)| name).collect()
}

#[cfg(target_os = "linux")]
fn run(out: &mut Out, source: &str, stop: &AtomicBool) -> Result<(), String> {
    gstreamer::init().map_err(|_| "The camera system could not start".to_string())?;
    let (from, names): (Vec<_>, Vec<_>) = sources().into_iter().unzip();
    let at = choose(&names, source)?;
    out.camera.clone_from(&names[at]);
    secpar_client::connlog::note("cam", "client", &format!("opening {} ({})", names[at], from[at]), 0);
    run_from(&from[at], out, stop)
}

/// [run] from any GStreamer source description (tests use a test picture), decoded to RGB at up to
/// the size that is sent.
#[cfg(target_os = "linux")]
fn run_from(source: &str, out: &mut Out, stop: &AtomicBool) -> Result<(), String> {
    use gstreamer::prelude::*;
    let pipeline = gstreamer::parse::launch(&format!(
        "{source} ! decodebin ! videoconvert ! videoscale ! videorate drop-only=true \
         ! video/x-raw,format=RGB,width=[1,{}],height=[1,{}],pixel-aspect-ratio=1/1,framerate=[1/1,60/1] \
         ! appsink name=sink max-buffers=1 drop=true sync=false",
        out.size.0, out.size.1
    ))
    .map_err(|_| "The camera system could not start (GStreamer's V4L2, PipeWire or video plugins are missing)".to_string())?
    .downcast::<gstreamer::Pipeline>()
    .map_err(|_| "The camera system could not start".to_string())?;
    let sink = pipeline
        .by_name("sink")
        .and_then(|e| e.downcast::<gstreamer_app::AppSink>().ok())
        .ok_or("The camera system could not start")?;
    struct Running(gstreamer::Pipeline);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.set_state(gstreamer::State::Null);
        }
    }
    let running = Running(pipeline);
    running.0.set_state(gstreamer::State::Playing).map_err(|_| "The camera could not be opened".to_string())?;
    let opened = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if let Some(message) = running.0.bus().and_then(|b| b.pop_filtered(&[gstreamer::MessageType::Error])) {
            if let gstreamer::MessageView::Error(e) = message.view() {
                let text = e.error().to_string();
                return Err(if text.to_lowercase().contains("permission") {
                    "This app may not use the camera. Check the camera's permissions.".into()
                } else {
                    format!("The camera stopped ({text})")
                });
            }
        }
        let Some(sample) = sink.try_pull_sample(gstreamer::ClockTime::from_mseconds(100)) else {
            if sink.is_eos() {
                return Err("The camera stopped".into());
            }
            if let Some(why) = silent(out, opened) {
                return Err(why);
            }
            continue;
        };
        if !out.due() {
            continue;
        }
        let (Some(buffer), Some(caps)) = (sample.buffer(), sample.caps()) else { continue };
        let Ok(info) = gstreamer_video::VideoInfo::from_caps(caps) else { continue };
        let Ok(map) = buffer.map_readable() else { continue };
        let (w, h, stride) = (info.width() as i32, info.height() as i32, info.stride()[0] as usize);
        let picture = fit(w, h, stride, &map, out.size);
        drop(map);
        let Some(picture) = picture else {
            unread(out, opened)?;
            continue;
        };
        if !out.send(&picture)? {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::crop;

    #[test]
    fn a_camera_opens_in_its_own_format() {
        use super::best;
        let hd = (1280, 720);
        // 4:3 only: the largest, never a 16:9 size it does not have.
        assert_eq!(best(&[(320, 240, 30.), (640, 480, 30.), (640, 480, 15.)], hd), Some(1));
        assert_eq!(best(&[(1920, 1080, 30.), (1280, 720, 30.), (640, 480, 30.)], hd), Some(1));
        assert_eq!(best(&[(1280, 720, 30.), (640, 480, 30.)], (1920, 1080)), Some(0));
        assert_eq!(best(&[(3840, 2160, 30.), (1920, 1080, 30.), (640, 480, 30.)], hd), Some(1));
        assert_eq!(best(&[(1280, 960, 30.), (1280, 720, 30.)], hd), Some(1));
        // The rate, then the order they came in.
        assert_eq!(best(&[(1280, 720, 10.), (1280, 720, 60.), (1280, 720, 30.), (1280, 720, 30.)], hd), Some(2));
        assert_eq!(best(&[], hd), None);
        assert_eq!(best(&[(0, 0, 30.)], hd), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn laptop_cameras_are_listed_once_and_without_their_raw_nodes() {
        for name in ["Intel IPU6 ISYS Capture 0", "Intel IPU7 ISYS Capture 12", "ipu3-cio2 1", "ipu3-imgu 0 viewfinder"] {
            assert!(super::raw(name), "{name}");
        }
        for name in ["Integrated Camera: Integrated C", "Intel MIPI Camera", "HD Webcam C920", "OBS Virtual Camera"] {
            assert!(!super::raw(name), "{name}");
        }
        // A webcam as /dev/video0 (81:0) and through libcamera.
        let known = [81 << 8];
        assert!(super::shared("20736", &known));
        assert!(super::shared("[ 20737, 20736 ]", &known));
        assert!(!super::shared("20737", &known));
        assert!(!super::shared("", &known));
        let two = |name: &str| ("s".to_string(), name.to_string());
        let names: Vec<_> = super::numbered(vec![two("A"), two("B"), two("A"), two("A 2"), two("A")]).into_iter().map(|c| c.1).collect();
        assert_eq!(names, ["A", "B", "A 2", "A 2 2", "A 3"]);
    }

    /// SDL leaves its camera out of the build when video is off; then nothing can be sent.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_camera_system_is_built_in_and_starts() {
        let sdl = super::Sdl::init();
        assert!(sdl.is_ok(), "SDL was built without its camera: keep SDL's video subsystem on in Cargo.toml");
        let driver = unsafe { sdl3_sys::camera::SDL_GetCurrentCameraDriver() };
        assert!(!driver.is_null());
        let name = unsafe { std::ffi::CStr::from_ptr(driver) }.to_string_lossy().into_owned();
        assert_ne!(name, "dummy", "only SDL's dummy camera driver was built");
    }

    /// Every frame shape a camera gives turns into a 1280x720 picture without touching SDL's
    /// blitters: an NV12 frame of exactly 1280x720 once divided by zero inside SDL and closed the app.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn camera_frames_of_any_format_become_1280x720() {
        use sdl3_sys::{pixels::*, surface::*};
        let jpeg = {
            let mut out = Vec::new();
            let grey = vec![128u8; 1280 * 720 * 3];
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70)
                .encode(&grey, 1280, 720, image::ExtendedColorType::Rgb8)
                .unwrap();
            out
        };
        for format in [SDL_PIXELFORMAT_NV12, SDL_PIXELFORMAT_YUY2, SDL_PIXELFORMAT_MJPG] {
            for (w, h) in [(1280, 720), (640, 480), (1920, 1080)] {
                let mut jpeg = jpeg.clone();
                let frame = unsafe {
                    if format == SDL_PIXELFORMAT_MJPG {
                        if (w, h) != (1280, 720) {
                            continue;
                        }
                        SDL_CreateSurfaceFrom(w, h, format, jpeg.as_mut_ptr().cast(), jpeg.len() as i32)
                    } else {
                        SDL_CreateSurface(w, h, format)
                    }
                };
                assert!(!frame.is_null(), "{} {w}x{h}", format.0);
                let picture = unsafe { super::picture(frame, (super::WIDTH, super::HEIGHT)) };
                unsafe { SDL_DestroySurface(frame) };
                let picture = picture.unwrap_or_else(|| panic!("{} {w}x{h} gave no picture", format.0));
                assert_eq!(picture.dimensions(), (super::WIDTH, super::HEIGHT));
            }
        }
    }

    /// A 4:3 picture goes out as 16:9 JPEGs of 1280x720, numbered from 0.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_four_by_three_camera_is_sent_as_1280x720_jpeg() {
        gstreamer::init().unwrap();
        if gstreamer::ElementFactory::find("videotestsrc").is_none() {
            eprintln!("GStreamer's base plugins are not installed: skipped");
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let mut out = super::Out::new(tx);
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let worker = s.spawn(|| super::run_from("videotestsrc is-live=true num-buffers=60 ! video/x-raw,width=640,height=480,framerate=30/1", &mut out, &stop));
            let first = rx.blocking_recv().expect("a frame");
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            worker.join().unwrap().unwrap();
            assert_eq!(first.0, 0);
            let jpeg = &first.1[8..];
            assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
            let picture = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap();
            assert_eq!((picture.width(), picture.height()), (super::WIDTH, super::HEIGHT));
        });
    }

    /// 30 pictures a second in, about 30 out. Pictures a moment early used to be thrown away, which
    /// halved it. This runs in real time, so a busy build machine may lose some; which ones are due is
    /// checked exactly in secpar_stream::camera.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_thirty_fps_camera_is_sent_whole() {
        gstreamer::init().unwrap();
        if gstreamer::ElementFactory::find("videotestsrc").is_none() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(256);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let mut out = super::Out::new(tx);
        let ended = super::run_from("videotestsrc is-live=true pattern=ball num-buffers=90 ! video/x-raw,width=1280,height=720,framerate=30/1", &mut out, &stop);
        assert_eq!(ended, Err("The camera stopped".into()));
        drop(out);
        let mut got = 0;
        while rx.try_recv().is_ok() {
            got += 1;
        }
        assert!(got >= 60, "{got} of 90 pictures went out");
    }

    /// A camera whose pictures can't be read says so, once it had time for a good one.
    #[test]
    fn pictures_that_cannot_be_read_end_in_an_error() {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let mut out = super::Out::new(tx);
        let now = std::time::Instant::now();
        assert_eq!(super::unread(&out, now), Ok(()));
        let Some(long_ago) = now.checked_sub(super::FIRST_PICTURE + super::STALLED + std::time::Duration::from_secs(1)) else { return };
        assert_eq!(super::unread(&out, long_ago), Err("The camera sent no picture".into()));
        out.last = Some(now);
        assert_eq!(super::unread(&out, long_ago), Ok(()));
        out.last = long_ago.checked_add(std::time::Duration::from_millis(500));
        assert_eq!(super::unread(&out, long_ago), Err("The camera stopped".into()));
    }

    /// Over the internet the camera is H.264, starts with a full picture and gives another when the
    /// host asks; a full queue leaves pictures out before they are made.
    #[test]
    fn the_camera_goes_out_as_video_when_the_stream_says_so() {
        use secpar_stream::camera::{is_full, is_video, STEPS};
        let _one = super::ONE.lock().unwrap_or_else(|e| e.into_inner());
        for size in [(1280, 720), (1920, 1080)] {
            let picture = image::RgbImage::from_fn(size.0, size.1, |x, y| image::Rgb([(x / 8) as u8, (y / 8) as u8, 90]));
            let (tx, mut rx) = tokio::sync::mpsc::channel(2);
            let mut out = super::Out::new(tx);
            (out.size, out.stream) = (size, true);
            let mut decoder = secpar_cam264::Decoder::new().unwrap();
            secpar_client::camera::set(STEPS[3], true);
            secpar_client::camera::full_asked();
            let mut next = |out: &mut super::Out| {
                assert_eq!(out.send(&picture), Ok(true));
                let packet = rx.try_recv().unwrap();
                let video = packet.1[8..].to_vec();
                assert!(is_video(&video));
                let shown = decoder.decode(&video).unwrap();
                assert_eq!((shown.w as u32, shown.h as u32), size);
                (packet.0, is_full(&video))
            };
            assert_eq!(next(&mut out), (0, true));
            assert_eq!(next(&mut out), (1, false));
            secpar_client::camera::ask_full();
            assert_eq!(next(&mut out), (2, true));
            assert_eq!(next(&mut out), (3, false));
            secpar_client::camera::set(STEPS[4], true);
            assert_eq!(next(&mut out), (4, true), "another bitrate starts over");
            for _ in 0..4 {
                assert_eq!(out.send(&picture), Ok(true));
            }
            assert_eq!((rx.try_recv().unwrap().0, rx.try_recv().unwrap().0), (5, 6));
            assert!(rx.try_recv().is_err());
            // On the local network: JPEG again.
            secpar_client::camera::set(STEPS[0], false);
            assert_eq!(out.send(&picture), Ok(true));
            let packet = rx.try_recv().unwrap();
            assert_eq!((packet.0, &packet.1[8..10]), (7, &[0xFF, 0xD8][..]));
            drop(rx);
            assert_eq!(out.send(&picture), Ok(false));
        }
    }

    #[test]
    fn a_chosen_camera_is_never_replaced_by_another() {
        let here = ["Integrated Camera".to_string(), "OBS Virtual Camera".into()];
        assert_eq!(super::choose(&here, ""), Ok(0));
        assert_eq!(super::choose(&here, "OBS Virtual Camera"), Ok(1));
        assert_eq!(super::choose(&here[..1], "OBS Virtual Camera"), Err("OBS Virtual Camera not found".into()));
        assert_eq!(super::choose(&[], ""), Err(super::NO_CAMERA.into()));
    }

    #[test]
    fn cameras_only_directshow_has_join_the_list_once() {
        use super::Found::*;
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let list = super::combine(&names(&["C920", "C920", "Built-in"]), &names(&["Built-in", "C920", "OBS Virtual Camera", "C920", "Action Cam Virtual Camera", "OBS Virtual Camera"]));
        let want = [("C920", Sdl(0)), ("C920 2", Sdl(1)), ("Built-in", Sdl(2)), ("OBS Virtual Camera", DirectShow(2)), ("Action Cam Virtual Camera", DirectShow(4)), ("OBS Virtual Camera 2", DirectShow(5))];
        assert_eq!(list, want.map(|(n, f)| (n.to_string(), f)));
    }

    /// A camera whose app restarts comes back by itself, and only that camera.
    #[test]
    fn a_camera_that_stops_is_opened_again() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        static TRIES: AtomicU32 = AtomicU32::new(0);
        fn run(out: &mut super::Out, source: &str, _: &AtomicBool) -> Result<(), String> {
            let picture = image::RgbImage::new(super::WIDTH, super::HEIGHT);
            match TRIES.fetch_add(1, Ordering::Relaxed) {
                0 => {
                    assert_eq!(source, "");
                    out.camera = "OBS Virtual Camera".into();
                    out.send(&picture)?;
                    Err("The camera stopped".into())
                }
                1 => {
                    assert_eq!(source, "OBS Virtual Camera");
                    Err("OBS Virtual Camera not found".into())
                }
                _ => out.send(&picture).map(|_| ()),
            }
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let mut out = super::Out::new(tx);
        assert_eq!(super::keep_sending(&mut out, "", &AtomicBool::new(false), run), Ok(()));
        assert_eq!((rx.try_recv().unwrap().0, rx.try_recv().unwrap().0), (0, 1), "the count goes on");
        // One that never gave a picture says why at once.
        fn never(_: &mut super::Out, _: &str, _: &AtomicBool) -> Result<(), String> { Err("The camera could not be opened".into()) }
        let mut out = super::Out::new(tokio::sync::mpsc::channel(1).0);
        assert_eq!(super::keep_sending(&mut out, "", &AtomicBool::new(false), never), Err("The camera could not be opened".into()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn encoders_are_no_cameras_but_a_loopback_waiting_for_its_app_is() {
        let caps = |driver: &[u8], all: u32, device: u32| {
            let mut c = [0u8; 104];
            c[..driver.len()].copy_from_slice(driver);
            c[84..88].copy_from_slice(&all.to_ne_bytes());
            c[88..92].copy_from_slice(&device.to_ne_bytes());
            super::captures(&c)
        };
        assert!(caps(b"uvcvideo", 0x84a0_0001, 0x0420_0001));
        assert!(!caps(b"uvcvideo", 0x84a0_0001, 0x04a0_0000), "a webcam's metadata device");
        assert!(!caps(b"hevc-enc", 0x8420_8000, 0x0420_8000), "an encoder");
        assert!(caps(b"v4l2 loopback", 0x8520_0002, 0x0520_0002));
    }

    /// For a computer with cameras: lists them, then opens the ones whose name has one of the words in
    /// SECPAR_CAMERAS (OBS,Broadcast) and says what came. The last picture of each goes to the folder
    /// SECPAR_CAMERA_PICTURES.
    #[test]
    #[ignore]
    fn cameras_here_give_pictures() {
        let words = std::env::var("SECPAR_CAMERAS").unwrap_or_default();
        let log = std::env::temp_dir().join("secpar-camera-test.log");
        let _ = std::fs::remove_file(&log);
        secpar_client::connlog::set_path(Some(log.clone()));
        println!("cameras: {:?}", super::cameras());
        let mut bad = Vec::new();
        for name in super::cameras().into_iter().filter(|n| words.split(',').any(|w| !w.is_empty() && n.contains(w))) {
            let (tx, mut rx) = tokio::sync::mpsc::channel(512);
            let started = std::time::Instant::now();
            let capture = super::Capture::test(tx, name.clone());
            let (mut first, mut frames, mut bytes, mut last) = (None, 0u32, 0usize, Vec::new());
            while started.elapsed().as_secs() < 12 && capture.problem().is_none() {
                while let Ok((_, frame)) = rx.try_recv() {
                    first.get_or_insert_with(std::time::Instant::now);
                    (frames, bytes, last) = (frames + 1, bytes + frame.len(), frame);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let seconds = first.map_or(1., |t: std::time::Instant| t.elapsed().as_secs_f32());
            println!("{name}: first picture after {:?}, {:.1} fps, {:.1} Mbps, problem {:?}", first.map(|t| t - started), frames as f32 / seconds, bytes as f32 * 8. / seconds / 1e6, capture.problem());
            if (frames as f32) < seconds * 10. {
                bad.push(name.clone());
            }
            if let (Some(dir), Some(jpeg)) = (std::env::var_os("SECPAR_CAMERA_PICTURES"), last.get(8..)) {
                let file: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
                std::fs::write(std::path::Path::new(&dir).join(format!("{file}.jpg")), jpeg).unwrap();
            }
        }
        secpar_client::connlog::flush();
        println!("{}", std::fs::read_to_string(&log).unwrap_or_default());
        secpar_client::connlog::set_path(None);
        let _ = std::fs::remove_file(&log);
        assert!(bad.is_empty(), "no picture, or hardly any, from {bad:?}");
    }

    #[test]
    fn crops_to_the_middle_sixteen_by_nine() {
        assert_eq!(crop(1280, 720), (0, 0, 1280, 720));
        assert_eq!(crop(640, 480), (0, 60, 640, 360));
        assert_eq!(crop(1920, 800), (249, 0, 1422, 800));
    }
}
