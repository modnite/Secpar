//! This device's microphone, sent to the host while the stream runs (docs/stream-protocol.md,
//! Microphone): the one chosen in Settings or the stream bar (the system's default otherwise), mixed to one channel at 48 kHz, 20 ms Opus packets with
//! in-band FEC so the host can recover a lost packet from the next one.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[cfg(target_os = "linux")]
mod sound_service;

/// Samples in one 20 ms packet at 48 kHz.
const FRAME: usize = 960;

/// Turns the input device's samples (any rate, already one channel) into 20 ms frames at 48 kHz.
#[derive(Default)]
pub(crate) struct Framer {
    /// Position between the last two input samples, in input samples.
    position: f64,
    last: f32,
    started: bool,
    frame: Vec<f32>,
}
impl Framer {
    pub(crate) fn push(&mut self, rate: u32, samples: &[f32], mut out: impl FnMut(&[f32])) {
        let step = rate as f64 / 48_000.0;
        for &sample in samples {
            if !self.started {
                self.last = sample;
                self.started = true;
                continue;
            }
            // Linear interpolation between the previous sample and this one.
            while self.position < 1.0 {
                let t = self.position as f32;
                self.frame.push(self.last + (sample - self.last) * t);
                if self.frame.len() == FRAME {
                    out(&self.frame);
                    self.frame.clear();
                }
                self.position += step;
            }
            self.position -= 1.0;
            self.last = sample;
        }
    }
}

/// The running microphone. Dropping it stops capture and ends the packet feed.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    problem: Arc<Mutex<Option<String>>>,
}
impl Capture {
    /// Starts capturing into `feed`. Problems (no input device, permission denied) show up in
    /// [Capture::problem] and capture stops.
    pub fn start(feed: mpsc::Sender<(u32, Vec<u8>)>, source: String) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let problem = Arc::new(Mutex::new(None));
        let thread = {
            let (stop, problem) = (stop.clone(), problem.clone());
            std::thread::Builder::new()
                .name("secpar-mic".into())
                .spawn(move || {
                    if let Err(error) = run(feed, &source, &stop) {
                        secpar_client::connlog::note("mic", "client", &error, 0);
                        *problem.lock().unwrap() = Some(error);
                    }
                })
                .ok()
        };
        Capture { stop, thread, problem }
    }
    /// Why capture stopped, once it has.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap().clone()
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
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
        let names: Vec<String> = sound_service::sources().into_iter().map(|(name, _)| name).collect();
        if !names.is_empty() {
            return names;
        }
    }
    let Ok(devices) = cpal::default_host().input_devices() else { return Vec::new() };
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
/// got their full name still find the first input of that name.
fn open(source: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if !source.is_empty() {
        if let Ok(devices) = host.input_devices() {
            let devices: Vec<cpal::Device> = devices.collect();
            let labels = unique(devices.iter().map(|d| label(d).unwrap_or_default()).collect());
            let at = labels.iter().position(|l| l == source).or_else(|| devices.iter().position(|d| d.description().is_ok_and(|n| n.name() == source)));
            if let Some(at) = at {
                return devices.into_iter().nth(at);
            }
        }
        secpar_client::connlog::note("mic", "client", &format!("{source} is not here; using the default microphone"), 0);
    }
    host.default_input_device()
}

fn run(feed: mpsc::Sender<(u32, Vec<u8>)>, source: &str, stop: &AtomicBool) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(64);
    let failed = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "linux")]
    if !source.is_empty() {
        if let Some((_, device)) = sound_service::sources().into_iter().find(|(name, _)| name == source) {
            let _input = sound_service::Input::start(&device, tx, failed.clone())?;
            return send(&feed, sound_service::RATE, &rx, &failed, stop);
        }
    }
    let device = open(source).ok_or("No microphone found on this device")?;
    let config = device.default_input_config().map_err(|_| "The microphone could not be opened")?;
    let (rate, channels) = (config.sample_rate(), config.channels().max(1) as usize);
    let on_error = {
        let failed = failed.clone();
        move |_| failed.store(true, Ordering::Relaxed)
    };
    // Mixed to one channel in the callback; the rest happens on this thread.
    fn mono<T: Copy>(data: &[T], channels: usize, f: impl Fn(T) -> f32) -> Vec<f32> {
        data.chunks(channels).map(|c| c.iter().map(|s| f(*s)).sum::<f32>() / c.len() as f32).collect()
    }
    let stream_config: cpal::StreamConfig = config.clone().into();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => {
            let tx = tx.clone();
            device.build_input_stream(&stream_config, move |d: &[f32], _: &_| { let _ = tx.try_send(mono(d, channels, |s| s)); }, on_error, None)
        }
        cpal::SampleFormat::I16 => {
            let tx = tx.clone();
            device.build_input_stream(&stream_config, move |d: &[i16], _: &_| { let _ = tx.try_send(mono(d, channels, |s| s as f32 / 32768.0)); }, on_error, None)
        }
        cpal::SampleFormat::U16 => {
            let tx = tx.clone();
            device.build_input_stream(&stream_config, move |d: &[u16], _: &_| { let _ = tx.try_send(mono(d, channels, |s| (s as f32 - 32768.0) / 32768.0)); }, on_error, None)
        }
        cpal::SampleFormat::I32 => {
            let tx = tx.clone();
            device.build_input_stream(&stream_config, move |d: &[i32], _: &_| { let _ = tx.try_send(mono(d, channels, |s| s as f32 / 2147483648.0)); }, on_error, None)
        }
        _ => return Err("The microphone's sample format is not supported".into()),
    }
    .map_err(|_| "The microphone could not be opened. Check that this app may use it.")?;
    drop(tx);
    stream.play().map_err(|_| "The microphone could not start")?;
    send(&feed, rate, &rx, &failed, stop)
}

/// Opus packets from one-channel samples at `rate`, until `stop` or the feed closes.
fn send(feed: &mpsc::Sender<(u32, Vec<u8>)>, rate: u32, rx: &std::sync::mpsc::Receiver<Vec<f32>>, failed: &AtomicBool, stop: &AtomicBool) -> Result<(), String> {
    let mut encoder = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).map_err(|_| "Could not start the Opus encoder")?;
    let _ = encoder.set_bitrate(opus::Bitrate::Bits(32_000));
    let _ = encoder.set_inband_fec(true);
    let _ = encoder.set_packet_loss_perc(10);
    let mut framer = Framer::default();
    let mut number = 0u32;
    let mut out = [0u8; 1275];
    let mut closed = false;
    while !stop.load(Ordering::Relaxed) && !closed {
        if failed.load(Ordering::Relaxed) {
            return Err("The microphone stopped".into());
        }
        let Ok(samples) = rx.recv_timeout(std::time::Duration::from_millis(100)) else { continue };
        framer.push(rate, &samples, |frame| {
            let Ok(len) = encoder.encode_float(frame, &mut out) else { return };
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0);
            let mut payload = now.to_be_bytes().to_vec();
            payload.extend_from_slice(&out[..len]);
            // A full queue means the connection is stalled: drop rather than add delay.
            if let Err(mpsc::error::TrySendError::Closed(_)) = feed.try_send((number, payload)) {
                closed = true;
            }
            number = number.wrapping_add(1);
        });
    }
    Ok(())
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
    fn a_tone_keeps_its_level_through_resampling() {
        let mut framer = Framer::default();
        let mut peak = 0f32;
        let tone: Vec<f32> = (0..44_100).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5).collect();
        framer.push(44_100, &tone, |f| peak = f.iter().fold(peak, |m, s| m.max(s.abs())));
        assert!((0.45..=0.5).contains(&peak), "peak {peak}");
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

    /// With a sound service running (e.g. `pactl load-module module-remap-source
    /// source_name=virtmic master=<sink>.monitor source_properties=device.description=VirtualMic`),
    /// its virtual source is listed and records. Needs a live sound service, so not run by default.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn sound_service_virtual_source_is_listed_and_records() {
        let names = inputs();
        eprintln!("inputs: {names:?}");
        assert!(names.iter().any(|n| n == "VirtualMic"), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("Monitor of")), "speaker monitors must stay out: {names:?}");
        let (tx, mut rx) = mpsc::channel(64);
        let capture = Capture::start(tx, "VirtualMic".into());
        let packet = rx.blocking_recv().expect("an Opus packet");
        assert!(packet.1.len() > 8);
        assert!(capture.problem().is_none());
    }
}
