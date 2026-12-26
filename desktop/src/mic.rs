//! This device's microphone, sent to the host while the stream runs (docs/stream-protocol.md,
//! Microphone): the one chosen in Settings or the stream bar (the system's default otherwise), as one
//! channel at 48 kHz, 20 ms Opus packets with in-band FEC so the host can recover a lost packet from
//! the next one.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub(crate) mod clean;
#[cfg(target_os = "linux")]
mod sound_service;

/// A microphone that is open and allowed gives its first sound well within this.
const FIRST_SOUND: Duration = Duration::from_secs(10);
/// Nothing for this long, not even silence, from one that worked: it is gone.
const STALLED: Duration = Duration::from_secs(3);
/// How long a microphone that stopped (unplugged, its app restarted) is waited for.
const COME_BACK: Duration = Duration::from_secs(15);

/// One microphone at a time: the next capture waits until the one before it has let go.
static ONE: Mutex<()> = Mutex::new(());

/// Samples in one 20 ms packet at 48 kHz.
const FRAME: usize = 960;

/// How loud the last 20 ms sent were (the bits of an f32, 0 to 1), for Settings.
static LEVEL: AtomicU32 = AtomicU32::new(0);
pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(Ordering::Relaxed))
}

/// Whether echo and noise are taken out ([clean]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Cleaning {
    /// On, but not for microphones that are a program.
    #[default]
    Automatic,
    On,
    Off,
}
impl Cleaning {
    pub const ALL: [(Cleaning, &'static str); 3] = [(Cleaning::Automatic, "Automatic"), (Cleaning::On, "On"), (Cleaning::Off, "Off")];
    fn wanted(self, microphone: &str) -> bool {
        match self {
            Cleaning::Automatic => !clean::is_virtual(microphone),
            Cleaning::On => true,
            Cleaning::Off => false,
        }
    }
}

/// Many channels to one. Virtual microphones often have eight channels with the voice on one or two,
/// and a stereo input may carry one microphone on its left side; the average of all of them would
/// make the voice quiet, so channels far below the loudest one do not count.
#[derive(Default)]
pub(crate) struct Mixer {
    /// How loud each channel has been lately, and how much it counts now.
    channels: Vec<(f32, f32)>,
}
impl Mixer {
    /// One-channel samples from interleaved ones; `f` turns a device's sample into -1 to 1.
    pub(crate) fn mix<T: Copy>(&mut self, data: &[T], channels: usize, rate: u32, f: impl Fn(T) -> f32) -> Vec<f32> {
        let channels = channels.max(1);
        if channels == 1 {
            return data.iter().map(|s| f(*s)).collect();
        }
        let mut out = Vec::with_capacity(data.len() / channels);
        // In blocks of about 5 ms, so what counts follows the voice.
        for block in data.chunks((rate as usize / 200).max(1) * channels) {
            let frames = block.len() / channels;
            if frames == 0 {
                break;
            }
            let fresh = self.channels.len() != channels;
            if fresh {
                self.channels = vec![(0., 0.); channels];
            }
            for (c, (loud, _)) in self.channels.iter_mut().enumerate() {
                let power = block.chunks_exact(channels).map(|s| f(s[c]).powi(2)).sum::<f32>() / frames as f32;
                // Up at once, down over about a second, so a pause between words changes nothing.
                *loud = power.max(*loud * 0.995);
            }
            let most = self.channels.iter().fold(0f32, |m, c| m.max(c.0));
            let before: Vec<f32> = self.channels.iter().map(|c| c.1).collect();
            for (loud, share) in &mut self.channels {
                // 20 dB below the loudest is noise or crosstalk.
                let want = if *loud > 0. && *loud >= most * 0.01 { 1. } else { 0. };
                *share = if fresh || most == 0. { want } else { *share + (want - *share) * 0.2 };
            }
            let (old, new): (f32, f32) = (before.iter().sum(), self.channels.iter().map(|c| c.1).sum());
            for (i, s) in block.chunks_exact(channels).enumerate() {
                // Slides from the last block's shares to these, so no step is heard.
                let t = if old > 0. { (i + 1) as f32 / frames as f32 } else { 1. };
                let sum: f32 = s.iter().enumerate().map(|(c, v)| f(*v) * (before[c] * (1. - t) + self.channels[c].1 * t)).sum();
                let shares = old * (1. - t) + new * t;
                out.push(if shares > 0. { sum / shares } else { 0. });
            }
        }
        out
    }
}

/// Turns the input device's samples (any rate, already one channel) into 20 ms frames at 48 kHz,
/// each from the samples around it, so that a 16 or 44.1 kHz microphone gets no rasp and a 96 kHz one
/// no whistling.
#[derive(Default)]
pub(crate) struct Framer {
    rate: u32,
    kernel: Kernel,
    /// Samples still needed, and where in them the next one out lies.
    held: Vec<f32>,
    at: f64,
    frame: Vec<f32>,
}
const PHASES: usize = 128;
/// Turns samples at one rate into another; the sound output (audio.rs) uses it too.
#[derive(Default)]
pub(crate) struct Kernel {
    /// Weights of the samples around a point, for [PHASES] + 1 places between two samples.
    weights: Vec<f32>,
    /// Samples around a point: half before it, half after.
    pub(crate) taps: usize,
}
impl Kernel {
    pub(crate) fn new(from: u32, to: u32) -> Kernel {
        let half = (16. * (from as f64 / to as f64).max(1.)).ceil();
        let cut = (to as f64 / from as f64).min(1.) * 0.95;
        let taps = half as usize * 2;
        let mut kernel = Vec::with_capacity((PHASES + 1) * taps);
        for phase in 0..=PHASES {
            let row: Vec<f64> = (0..taps)
                .map(|k| {
                    let x = k as f64 - (half - 1.) - phase as f64 / PHASES as f64;
                    let turn = std::f64::consts::PI * x;
                    let sinc = if x == 0. { cut } else { (turn * cut).sin() / turn };
                    let window = 0.42 + 0.5 * (turn / half).cos() + 0.08 * (2. * turn / half).cos();
                    if x.abs() > half { 0. } else { sinc * window }
                })
                .collect();
            let sum: f64 = row.iter().sum();
            kernel.extend(row.iter().map(|w| (w / sum) as f32));
        }
        Kernel { weights: kernel, taps }
    }
    /// The weights `t` (0 to 1) after the middle sample: two rows, and how far to go from the first
    /// to the second.
    pub(crate) fn around(&self, t: f64) -> (&[f32], &[f32], f32) {
        let place = t * PHASES as f64;
        let phase = (place as usize).min(PHASES - 1);
        (&self.weights[phase * self.taps..][..self.taps], &self.weights[(phase + 1) * self.taps..][..self.taps], (place - phase as f64) as f32)
    }
}
impl Framer {
    fn set_rate(&mut self, rate: u32) {
        (self.rate, self.kernel) = (rate, Kernel::new(rate, 48_000));
        (self.held, self.at) = (vec![0.; self.kernel.taps / 2 - 1], 0.);
    }

    fn give(&mut self, sample: f32, out: &mut impl FnMut(&[f32])) {
        self.frame.push(sample);
        if self.frame.len() == FRAME {
            out(&self.frame);
            self.frame.clear();
        }
    }

    pub(crate) fn push(&mut self, rate: u32, samples: &[f32], mut out: impl FnMut(&[f32])) {
        if rate == 48_000 {
            for sample in samples {
                self.give(*sample, &mut out);
            }
            return;
        }
        if self.rate != rate {
            self.set_rate(rate);
        }
        self.held.extend_from_slice(samples);
        let step = rate as f64 / 48_000.0;
        while self.at as usize + self.kernel.taps <= self.held.len() {
            let from = self.at as usize;
            let near = &self.held[from..from + self.kernel.taps];
            let (a, b, t) = self.kernel.around(self.at.fract());
            let sample = near.iter().zip(a.iter().zip(b)).map(|(s, (a, b))| s * (a + (b - a) * t)).sum();
            self.give(sample, &mut out);
            self.at += step;
        }
        let done = (self.at as usize).min(self.held.len());
        self.held.drain(..done);
        self.at -= done as f64;
    }
}

/// The running microphone. Dropping it stops capture and ends the packet feed. Closing a device can
/// take a moment, so that is not waited for here: the stream's window would stand still meanwhile.
pub struct Capture {
    stop: Arc<AtomicBool>,
    problem: Arc<Mutex<Option<String>>>,
    moved: Arc<Mutex<Option<String>>>,
}
impl Capture {
    /// Starts capturing into `feed`. Problems (no input device, permission denied) show up in
    /// [Capture::problem] and capture stops.
    pub fn start(feed: mpsc::Sender<(u32, Vec<u8>)>, source: String, cleaning: Cleaning) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let (problem, moved) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
        let (halt, tell, to) = (stop.clone(), problem.clone(), moved.clone());
        let started = std::thread::Builder::new().name("secpar-mic".into()).spawn(move || {
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let sent = Out::new(feed, cleaning, to).and_then(|out| {
                #[cfg(target_os = "macos")]
                if !crate::allowed::ask(crate::allowed::Device::Microphone, || halt.load(Ordering::Relaxed) || out.feed.is_closed())? {
                    return Ok(());
                }
                keep_sending(out, &source, &halt)
            });
            LEVEL.store(0, Ordering::Relaxed);
            if let Err(error) = sent {
                secpar_client::connlog::note("mic", "client", &error, 0);
                *tell.lock().unwrap() = Some(error);
            }
        });
        if started.is_err() {
            *problem.lock().unwrap() = Some("The microphone could not start".into());
        }
        Capture { stop, problem, moved }
    }
    /// The microphone it went to when the system's default changed, once.
    pub fn moved(&self) -> Option<String> {
        self.moved.lock().unwrap().take()
    }
    /// Why capture stopped, once it has.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap().clone()
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Captures until `stop`. A microphone that worked and then stopped is opened again as soon as it is
/// back: unplugged and plugged in, or a virtual one whose app restarted.
fn keep_sending(mut out: Out, source: &str, stop: &AtomicBool) -> Result<(), String> {
    let mut gone: Option<(Instant, Option<Instant>)> = None;
    loop {
        let Err(error) = run(&mut out, source, gone.is_some(), stop) else { return Ok(()) };
        let Some(last) = out.last else { return Err(error) };
        let since = match gone {
            // It gave sound since: a new stop.
            Some((since, seen)) if seen == Some(last) => since,
            _ => {
                secpar_client::connlog::note("mic", "client", &format!("{error}; waiting for it"), 0);
                Instant::now()
            }
        };
        gone = Some((since, Some(last)));
        if since.elapsed() > COME_BACK {
            return Err("The microphone stopped".into());
        }
        for _ in 0..5 {
            if stop.load(Ordering::Relaxed) || out.feed.is_closed() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The microphones here, by name. Secpar's own virtual microphone (on a computer that also hosts)
/// is left out: sending it back would loop. Virtual microphones (NVIDIA Broadcast, OBS, VoiceMeeter)
/// are listed like any other. On Linux the sound service's own list comes first: virtual sources
/// made in PipeWire or PulseAudio never show up as ALSA devices.
pub fn inputs() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let names: Vec<String> = sound_service::sources().into_iter().map(|s| s.name).collect();
        if !names.is_empty() {
            return names;
        }
    }
    let Ok(devices) = crate::audio::host().input_devices() else { return Vec::new() };
    unique(devices.filter_map(|d| label(&d)).collect()).into_iter().filter(|n| !n.is_empty()).collect()
}

/// What a person calls an input. Windows names every endpoint "Microphone" and keeps the part that
/// tells them apart ("Microphone (NVIDIA Broadcast)") in its friendly name, so that one is used.
fn label(device: &cpal::Device) -> Option<String> {
    let description = device.description().ok()?;
    let name = description.extended().first().map(String::as_str).filter(|n| !n.trim().is_empty()).unwrap_or(description.name());
    let name = name.trim();
    (!name.is_empty() && !name.contains("Secpar Microphone")).then(|| name.to_string())
}

/// Names that repeat get a number, so every input stays listed and can be picked. ALSA lists one
/// card several times over (hw, plughw, sysdefault) under one name, so there a repeat is the same
/// input and is left out.
fn unique(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        if cfg!(target_os = "linux") && out.contains(&name) {
            out.push(String::new());
            continue;
        }
        let mut label = name.clone();
        let mut n = 1;
        while out.contains(&label) {
            n += 1;
            label = format!("{name} {n}");
        }
        out.push(label);
    }
    out
}

/// The chosen microphone when it is there, else the system's default. Names saved before inputs
/// got their full name still find the first input of that name. With `only`, a chosen one that is
/// not there is not replaced: it was here a moment ago and may come back.
fn open(source: &str, only: bool) -> Option<cpal::Device> {
    let host = crate::audio::host();
    if !source.is_empty() {
        if let Ok(devices) = host.input_devices() {
            let devices: Vec<cpal::Device> = devices.collect();
            let labels = unique(devices.iter().map(|d| label(d).unwrap_or_default()).collect());
            let at = labels.iter().position(|l| l == source).or_else(|| devices.iter().position(|d| d.description().is_ok_and(|n| n.name() == source)));
            if let Some(at) = at {
                return devices.into_iter().nth(at);
            }
        }
        if only {
            return None;
        }
        secpar_client::connlog::note("mic", "client", &format!("{source} is not here; using the default microphone"), 0);
    }
    // Secpar's own microphone can be the default on a computer that also hosts.
    default_input(&host).filter(|d| label(d).is_some()).or_else(|| host.input_devices().ok()?.find(|d| label(d).is_some()))
}

/// The system's default microphone, or on a Mac the built-in one while that would be the Bluetooth
/// headphones' own.
fn default_input(host: &cpal::Host) -> Option<cpal::Device> {
    #[cfg(target_os = "macos")]
    if let Some(uid) = crate::mac_mic::instead_of_headphones() {
        if let Some(device) = host.input_devices().ok()?.find(|d| d.id().is_ok_and(|id| id.1 == uid)) { return Some(device); }
    }
    host.default_input_device()
}

/// One open microphone. It closes with `lost`, which owns it.
struct Input {
    name: String,
    rate: u32,
    sound: std::sync::mpsc::Receiver<Vec<f32>>,
    failed: Arc<AtomicBool>,
    /// Whether the system gave another microphone in its place.
    lost: Box<dyn Fn() -> bool>,
}

/// The microphone the system uses by itself, looked up every other second while one is sent.
struct SystemDefault {
    name: Arc<Mutex<Option<String>>>,
}
impl SystemDefault {
    fn watch() -> SystemDefault {
        let name = Arc::new(Mutex::new(None));
        let to = Arc::downgrade(&name);
        let _ = std::thread::Builder::new().name("secpar-mic-default".into()).spawn(move || {
            let mut before = None;
            #[cfg(target_os = "macos")]
            let mut known = None;
            while to.strong_count() > 0 {
                #[cfg(not(target_os = "macos"))]
                let now = default_name();
                #[cfg(target_os = "macos")]
                let now = named(&mut known, default_input(&crate::audio::host()).and_then(|d| d.id().ok()), default_name);
                // Twice the same: a headset that is plugged in comes and goes for a moment.
                if let Some(to) = to.upgrade().filter(|_| now.is_some() && now == before) {
                    *to.lock().unwrap() = now.clone();
                }
                before = now;
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        SystemDefault { name }
    }
    fn is_other(&self, name: &str) -> bool {
        self.name.lock().unwrap().as_ref().is_some_and(|n| n != name)
    }
}

/// The name of the default microphone `id`, looked up again only when it is another one: on macOS a
/// name costs opening several audio units.
#[cfg(any(target_os = "macos", test))]
fn named<Id: PartialEq>(known: &mut Option<(Id, String)>, id: Option<Id>, look: impl FnOnce() -> Option<String>) -> Option<String> {
    if let (Some((before, name)), Some(id)) = (&*known, &id) {
        if before == id {
            return Some(name.clone());
        }
    }
    let name = look();
    *known = id.zip(name.clone());
    name
}

/// The name [open_input] would give the default microphone.
fn default_name() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let sources = sound_service::sources();
        if !sources.is_empty() {
            return sound_service::default(&sources).map(|s| s.name.clone());
        }
    }
    open("", false).and_then(|d| label(&d))
}

/// Captures until `stop`, the feed closes or the microphone stops. `again`: it worked before.
fn run(out: &mut Out, source: &str, again: bool, stop: &AtomicBool) -> Result<(), String> {
    let mut input = open_input(source, again)?;
    let default = source.is_empty().then(SystemDefault::watch);
    let mut tried: Option<Instant> = None;
    loop {
        let mut next: Option<Input> = None;
        // The old one is sent until the new one gives sound, so hardly anything is missed.
        let mut other = || {
            if let Some(new) = &next {
                if new.sound.try_recv().is_ok() {
                    return true;
                }
                if new.failed.load(Ordering::Relaxed) || tried.is_some_and(|t| t.elapsed() > Duration::from_secs(4)) {
                    secpar_client::connlog::note("mic", "client", "the new default microphone gave no sound", 0);
                    next = None;
                }
                return false;
            }
            if tried.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) || !default.as_ref().is_some_and(|d| d.is_other(&input.name)) {
                return false;
            }
            tried = Some(Instant::now());
            match open_input("", false) {
                Ok(new) if new.name != input.name => next = Some(new),
                Ok(_) => {}
                Err(e) => secpar_client::connlog::note("mic", "client", &format!("the new default microphone did not open: {e}"), 0),
            }
            false
        };
        if !out.send(&input, &mut other, stop)? {
            return Ok(());
        }
        if let Some(new) = next {
            *out.moved.lock().unwrap() = Some(new.name.clone());
            input = new;
        }
    }
}

fn open_input(source: &str, again: bool) -> Result<Input, String> {
    let (tx, sound) = std::sync::mpsc::sync_channel::<Vec<f32>>(64);
    let failed = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "linux")]
    {
        let sources = sound_service::sources();
        if !sources.is_empty() {
            let chosen = sources.iter().find(|s| s.name == source);
            if chosen.is_none() && !source.is_empty() {
                if again {
                    return Err("The microphone stopped".into());
                }
                secpar_client::connlog::note("mic", "client", &format!("{source} is not here; using the default microphone"), 0);
            }
            let chosen = chosen.or_else(|| sound_service::default(&sources));
            let name = chosen.map(|s| s.name.clone()).unwrap_or_default();
            secpar_client::connlog::note("mic", "client", &format!("opening {}", if name.is_empty() { "the default microphone" } else { &name }), 0);
            let input = sound_service::Input::start(chosen.map(|s| &s.device), tx, failed.clone())?;
            // PulseAudio hands over another microphone when the chosen one goes away, and also when
            // the default changes from it. Nobody asked for that one.
            let picked = chosen.is_some_and(|s| s.name == source).then(|| source.to_string());
            let right = std::cell::Cell::new(false);
            let lost = move || {
                let Some(picked) = &picked else { return false };
                if !input.moved() {
                    right.set(true);
                    return false;
                }
                right.get() || !sound_service::sources().iter().any(|s| s.name == *picked)
            };
            return Ok(Input { name, rate: sound_service::RATE, sound, failed, lost: Box::new(lost) });
        }
    }
    let device = open(source, again).ok_or("No microphone found on this device")?;
    let config = device.default_input_config().map_err(|_| "The microphone could not be opened")?;
    let (rate, channels) = (config.sample_rate(), config.channels().max(1) as usize);
    let name = label(&device).unwrap_or_default();
    let what = format!("opening {name}: {channels} channels, {rate} Hz, {:?}", config.sample_format());
    secpar_client::connlog::note("mic", "client", &what, 0);
    let on_error = {
        let failed = failed.clone();
        // A short gap in the sound is no reason to stop.
        move |e| failed.fetch_or(!matches!(e, cpal::StreamError::BufferUnderrun), Ordering::Relaxed)
    };
    /// Mixed to one channel in the callback; the rest happens on this thread.
    fn input<T>(device: &cpal::Device, config: &cpal::StreamConfig, tx: std::sync::mpsc::SyncSender<Vec<f32>>, mut on_error: impl FnMut(cpal::StreamError) -> bool + Send + 'static) -> Result<cpal::Stream, cpal::BuildStreamError>
    where
        T: cpal::SizedSample,
        f32: cpal::FromSample<T>,
    {
        let (channels, rate, mut mixer) = (config.channels as usize, config.sample_rate, Mixer::default());
        let take = move |d: &[T], _: &cpal::InputCallbackInfo| {
            let _ = tx.try_send(mixer.mix(d, channels, rate, |s| <f32 as cpal::Sample>::from_sample(s)));
        };
        device.build_input_stream(config, take, move |e| { on_error(e); }, None)
    }
    let settings: cpal::StreamConfig = config.clone().into();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => input::<f32>(&device, &settings, tx, on_error),
        cpal::SampleFormat::F64 => input::<f64>(&device, &settings, tx, on_error),
        cpal::SampleFormat::I16 => input::<i16>(&device, &settings, tx, on_error),
        cpal::SampleFormat::U16 => input::<u16>(&device, &settings, tx, on_error),
        cpal::SampleFormat::I24 => input::<cpal::I24>(&device, &settings, tx, on_error),
        cpal::SampleFormat::I32 => input::<i32>(&device, &settings, tx, on_error),
        cpal::SampleFormat::U8 => input::<u8>(&device, &settings, tx, on_error),
        _ => return Err("The microphone's sample format is not supported".into()),
    }
    .map_err(|_| "The microphone could not be opened. Check that this app may use it.")?;
    stream.play().map_err(|_| "The microphone could not start")?;
    let lost = move || {
        let _open = &stream;
        false
    };
    Ok(Input { name, rate, sound, failed, lost: Box::new(lost) })
}

/// Where one capture's sound goes: Opus packets, numbered from 0.
struct Out {
    feed: mpsc::Sender<(u32, Vec<u8>)>,
    encoder: opus::Encoder,
    number: u32,
    last: Option<Instant>,
    cleaning: Cleaning,
    moved: Arc<Mutex<Option<String>>>,
}
impl Out {
    fn new(feed: mpsc::Sender<(u32, Vec<u8>)>, cleaning: Cleaning, moved: Arc<Mutex<Option<String>>>) -> Result<Out, String> {
        let mut encoder = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).map_err(|_| "Could not start the Opus encoder")?;
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(32_000));
        let _ = encoder.set_inband_fec(true);
        let _ = encoder.set_packet_loss_perc(10);
        Ok(Out { feed, encoder, number: 0, last: None, cleaning, moved })
    }

    /// Sends what `input` hears until `stop`, the feed closes or it stops. True: `other` is wanted
    /// now, and this one still works.
    fn send(&mut self, input: &Input, other: &mut dyn FnMut() -> bool, stop: &AtomicBool) -> Result<bool, String> {
        let mut framer = Framer::default();
        let mut clean = self.cleaning.wanted(&input.name).then(clean::Clean::new);
        let mut cleaned = Vec::with_capacity(FRAME);
        let mut packet = [0u8; 1275];
        let (opened, mut heard) = (Instant::now(), false);
        while !stop.load(Ordering::Relaxed) {
            if input.failed.load(Ordering::Relaxed) || (input.lost)() {
                return Err("The microphone stopped".into());
            }
            if other() {
                return Ok(true);
            }
            let Ok(samples) = input.sound.recv_timeout(Duration::from_millis(100)) else {
                match self.last.filter(|_| heard) {
                    None if opened.elapsed() > FIRST_SOUND => return Err("The microphone sent no sound".into()),
                    Some(last) if last.elapsed() > STALLED => return Err("The microphone stopped".into()),
                    _ => continue,
                }
            };
            (self.last, heard) = (Some(Instant::now()), true);
            let mut closed = false;
            framer.push(input.rate, &samples, |frame| {
                cleaned.clear();
                cleaned.extend_from_slice(frame);
                if let Some(clean) = &mut clean {
                    clean.frame(&mut cleaned);
                }
                LEVEL.store(cleaned.iter().fold(0f32, |m, s| m.max(s.abs())).min(1.).to_bits(), Ordering::Relaxed);
                let Ok(len) = self.encoder.encode_float(&cleaned, &mut packet) else { return };
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0);
                let mut payload = now.to_be_bytes().to_vec();
                payload.extend_from_slice(&packet[..len]);
                // A full queue means the connection is stalled: drop rather than add delay.
                if let Err(mpsc::error::TrySendError::Closed(_)) = self.feed.try_send((self.number, payload)) {
                    closed = true;
                }
                self.number = self.number.wrapping_add(1);
            });
            if closed {
                break;
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(rate: u32, seconds: f32) -> usize {
        let mut framer = Framer::default();
        let mut n = 0;
        let input: Vec<f32> = (0..(rate as f32 * seconds) as usize).map(|i| (i as f32 * 0.01).sin()).collect();
        for chunk in input.chunks(441) {
            framer.push(rate, chunk, |f| {
                assert_eq!(f.len(), FRAME);
                n += 1;
            });
        }
        n
    }

    #[test]
    fn any_input_rate_becomes_fifty_frames_a_second() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let n = frames(rate, 2.0);
            assert!((99..=100).contains(&n), "{rate} Hz gave {n} frames in 2 s");
        }
    }

    #[test]
    fn a_default_microphone_is_named_once() {
        let (mut known, mut looked) = (None, 0);
        for (id, name) in [(Some(1), "a"), (Some(1), "a"), (Some(2), "b"), (Some(2), "b"), (None, "c"), (Some(1), "a")] {
            let found = super::named(&mut known, id, || {
                looked += 1;
                Some(name.into())
            });
            assert_eq!(found.as_deref(), Some(name));
        }
        assert_eq!(looked, 4);
        // A microphone without a name is asked again.
        assert_eq!(super::named(&mut known, Some(3), || None), None);
        assert_eq!(super::named(&mut known, Some(3), || Some("d".into())).as_deref(), Some("d"));
    }

    #[test]
    fn a_tone_keeps_its_level_through_resampling() {
        for (rate, hertz) in [(44_100, 440.), (16_000, 6_000.), (44_100, 10_000.), (96_000, 1_000.)] {
            let out = resampled(rate, hertz as f64);
            let level = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32 * 2.).sqrt();
            assert!((0.48..=0.52).contains(&level), "{hertz} Hz at {rate} came out at {level}");
            // What is left after taking the tone itself out: rasp.
            let turn = |i: usize| i as f32 * hertz * std::f32::consts::TAU / 48_000.;
            let part = |f: fn(f32) -> f32| 2. * out.iter().enumerate().map(|(i, s)| s * f(turn(i))).sum::<f32>() / out.len() as f32;
            let (a, b) = (part(f32::sin), part(f32::cos));
            let rest = (out.iter().enumerate().map(|(i, s)| (s - a * turn(i).sin() - b * turn(i).cos()).powi(2)).sum::<f32>() / out.len() as f32).sqrt();
            assert!(rest < 0.005, "{hertz} Hz at {rate} got {rest} of rasp");
        }
        // Above what 48 kHz can hold: gone, not folded down to an audible tone.
        assert!(resampled(96_000, 30_000.).iter().all(|s| s.abs() < 0.005));
    }

    /// A tone of 0.5 at `rate`, as it comes out at 48 kHz without its first and last moments.
    fn resampled(rate: u32, hertz: f64) -> Vec<f32> {
        let tone: Vec<f32> = (0..rate as usize).map(|i| ((i as f64 * hertz * std::f64::consts::TAU / rate as f64).sin() * 0.5) as f32).collect();
        let (mut framer, mut out) = (Framer::default(), Vec::new());
        for chunk in tone.chunks(333) {
            framer.push(rate, chunk, |f| out.extend_from_slice(f));
        }
        out[4_800..43_200].to_vec()
    }

    /// The voice on one of eight channels, or on the left of two with hiss on the right, is as loud as
    /// from a microphone with one channel; two equal channels stay as they are.
    #[test]
    fn silent_channels_do_not_make_the_voice_quiet() {
        let voice: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let mut eight = vec![0f32; voice.len() * 8];
        let mut left = vec![0f32; voice.len() * 2];
        let mut both = vec![0f32; voice.len() * 2];
        for (i, v) in voice.iter().enumerate() {
            eight[i * 8 + 1] = *v;
            left[i * 2] = *v;
            left[i * 2 + 1] = if i % 2 == 0 { 0.004 } else { -0.004 };
            both[i * 2] = *v;
            both[i * 2 + 1] = *v;
        }
        for (name, data, channels) in [("one of eight", eight, 8), ("left with hiss", left, 2), ("both", both, 2)] {
            let mut mixer = Mixer::default();
            let out: Vec<f32> = data.chunks(480 * channels).flat_map(|c| mixer.mix(c, channels, 48_000, |s| s)).collect();
            assert_eq!(out.len(), voice.len());
            assert!(out.iter().zip(&voice).all(|(a, b)| (a - b).abs() < 0.01), "{name}");
        }
        assert!(Mixer::default().mix(&[0f32; 64], 8, 48_000, |s| s).iter().all(|s| *s == 0.));
    }

    /// Someone starts talking on the other channel: no step in the sound, and full level soon after.
    #[test]
    fn a_change_of_channel_is_not_heard_as_a_click() {
        let mut mixer = Mixer::default();
        let data: Vec<f32> = (0..48_000).flat_map(|i| if i < 24_000 { [0.5, 0.] } else { [0., 0.5] }).collect();
        let out: Vec<f32> = data.chunks(960).flat_map(|c| mixer.mix(c, 2, 48_000, |s| s)).collect();
        assert!((out[23_000] - 0.5).abs() < 0.01);
        assert!(out[24_001..].windows(2).all(|w| (w[1] - w[0]).abs() < 0.01));
        assert!(out[24_000 + 7_200] > 0.24, "{}", out[24_000 + 7_200]);
    }

    /// Repeated names stay pickable on Windows and macOS; ALSA's repeats of one card fold away.
    #[test]
    fn repeated_names_stay_apart() {
        let names = unique(vec!["Microphone".into(), "Microphone".into(), "Headset".into()]);
        if cfg!(target_os = "linux") {
            assert_eq!(names, ["Microphone", "", "Headset"]);
        } else {
            assert_eq!(names, ["Microphone", "Microphone 2", "Headset"]);
        }
    }

    /// Needs a live sound service (`pulseaudio --start`), so not run by default. Makes a virtual
    /// microphone with a tone on one of eight channels; it is listed, heard (PulseAudio mixes the
    /// eight down to two by itself), waited for when it goes away, and never replaced meanwhile.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn a_virtual_microphone_is_heard_and_waited_for() {
        fn pactl(args: &[&str]) -> String {
            let out = std::process::Command::new("pactl").args(args).output().expect("pactl");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
        let map = "front-left,front-right,front-center,lfe,rear-left,rear-right,side-left,side-right";
        let channel_map = format!("channel_map={map}");
        let mic = ["load-module", "module-remap-source", "source_name=virtmic", "master=virtsink.monitor", "channels=8", &channel_map, "remix=no", "source_properties=device.description=VirtualMic"];
        let sink = pactl(&["load-module", "module-null-sink", "sink_name=virtsink", "channels=8", &channel_map]);
        let source = pactl(&mic);
        gstreamer::init().unwrap();
        use gstreamer::prelude::*;
        // Only the second channel sounds.
        let tone = gstreamer::parse::launch(
            "audiotestsrc is-live=true volume=0.5 ! audio/x-raw,rate=48000,channels=1 ! audioconvert mix-matrix=<<0.0>,<1.0>,<0.0>,<0.0>,<0.0>,<0.0>,<0.0>,<0.0>> \
             ! audio/x-raw,channels=8,channel-mask=(bitmask)0xc3f ! pulsesink device=virtsink",
        )
        .unwrap();
        tone.set_state(gstreamer::State::Playing).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let names = inputs();
        assert!(names.iter().any(|n| n == "VirtualMic"), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("Monitor of")), "speaker monitors must stay out: {names:?}");
        let (tx, mut rx) = mpsc::channel(4096);
        let capture = Capture::start(tx, "VirtualMic".into(), Cleaning::Automatic);
        let mut decoder = opus::Decoder::new(48_000, opus::Channels::Mono).unwrap();
        let mut hear = |seconds: f32| {
            let (until, mut packets, mut peak) = (Instant::now() + Duration::from_secs_f32(seconds), 0, 0f32);
            while Instant::now() < until {
                while let Ok((_, packet)) = rx.try_recv() {
                    let mut pcm = [0f32; FRAME];
                    let _ = decoder.decode_float(&packet[8..], &mut pcm, false);
                    peak = pcm.iter().fold(peak, |m, s| m.max(s.abs()));
                    packets += 1;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            (packets, peak)
        };
        let first = hear(3.);
        pactl(&["unload-module", &source]);
        hear(1.);
        let away = hear(3.);
        let waiting = capture.problem();
        let source = pactl(&mic);
        hear(1.);
        let back = hear(3.);
        let _ = tone.set_state(gstreamer::State::Null);
        pactl(&["unload-module", &source]);
        pactl(&["unload-module", &sink]);
        eprintln!("inputs {names:?}, first {first:?}, away {away:?}, back {back:?}");
        assert!(first.0 > 120 && first.1 > 0.25, "{first:?}");
        assert_eq!((away.0, waiting), (0, None));
        assert!(back.0 > 100 && back.1 > 0.25, "{back:?}");
    }

    /// The system's default changes while it is sent: the new one takes over. One that was picked
    /// by name stays.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn the_default_microphone_is_followed() {
        let pactl = |args: &[&str]| assert!(std::process::Command::new("pactl").args(args).status().expect("pactl").success());
        for n in ["one", "two"] {
            pactl(&["load-module", "module-null-sink", &format!("sink_name=sink{n}")]);
            pactl(&["load-module", "module-remap-source", &format!("source_name=mic{n}"), &format!("master=sink{n}.monitor"), &format!("source_properties=device.description=Mic{n}")]);
        }
        pactl(&["set-default-source", "micone"]);
        let numbers = |rx: &mut mpsc::Receiver<(u32, Vec<u8>)>| std::iter::from_fn(|| rx.try_recv().ok()).map(|p| p.0).collect::<Vec<_>>();
        let on = || {
            let list = |what| String::from_utf8(std::process::Command::new("pactl").args(["list", "short", what]).output().unwrap().stdout).unwrap();
            let outputs = list("source-outputs");
            let ours: Vec<_> = outputs.lines().filter(|l| l.contains("protocol-native")).filter_map(|l| l.split('\t').nth(1)).collect();
            list("sources").lines().filter(|l| ours.contains(&l.split('\t').next().unwrap())).filter_map(|l| l.split('\t').nth(1)).collect::<Vec<_>>().join(" ")
        };
        {
            let (tx, mut rx) = mpsc::channel(4096);
            let default = Capture::start(tx, String::new(), Cleaning::On);
            std::thread::sleep(Duration::from_secs(5));
            assert_eq!((default.moved(), on().as_str()), (None, "micone"));
            let before = numbers(&mut rx);
            pactl(&["set-default-source", "mictwo"]);
            std::thread::sleep(Duration::from_secs(8));
            let after = numbers(&mut rx);
            assert_eq!((default.moved().as_deref(), on().as_str(), default.problem()), (Some("Mictwo"), "mictwo", None));
            // PulseAudio moves the old one too, which takes a second with these.
            assert!(before.len() > 140 && after.len() > 300, "{} then {}", before.len(), after.len());
            assert!(before.iter().chain(&after).zip(before[0]..).all(|(n, i)| *n == i), "numbers go on");
        }
        let (tx, _packets) = mpsc::channel(4096);
        let picked = Capture::start(tx, "Mictwo".into(), Cleaning::On);
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(on(), "mictwo");
        pactl(&["set-default-source", "micone"]);
        std::thread::sleep(Duration::from_secs(5));
        assert_eq!((picked.moved(), on().as_str(), picked.problem()), (None, "mictwo", None));
    }
}
