use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
#[cfg(target_os = "linux")]
mod pulse;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    sync::atomic::{AtomicBool, Ordering},
};
use secpar_client::session::Sound;
const MAX_SAMPLES: usize = 48_000 / 5 * 2; // 200 ms maximum; discard old audio instead of adding latency.
/// Samples per channel in one packet.
const PACKET: usize = 480;
type Decoder = Arc<Mutex<opus::Decoder>>;
#[derive(Default)]
struct Buffer {
    pcm: VecDeque<f32>,
    position: f64,
    audible_frames: u64,
    pushed_frames: u64,
    dropped_frames: u64,
    rendered_frames: u64,
    /// Fills short gaps with the codec's guess; None leaves them silent.
    decoder: Option<Decoder>,
    /// Guessed packets played since the last real one.
    guessed: u32,
    guesses: u64,
    /// The last guess faded out, so the next real sound fades in.
    faded: bool,
    /// Audio held before playing again after the queue ran dry; see [`Buffer::count_dry`].
    reserve_ms: u32,
    /// Kept while the host sends packets twice: a spare comes one packet late.
    spare_ms: u32,
    refilling: bool,
    playing: bool,
    /// Something was played since the output opened.
    started: bool,
    last_dry: Option<u64>,
    /// `reserve_ms` and `last_dry` before the last run-dry; see [`Buffer::after_pause`].
    before_dry: Option<(u32, Option<u64>)>,
    calm_from: u64,
    /// The shortest the queue has been since `low_from`: sound that only makes everything late.
    low: usize,
    low_from: u64,
    /// Playing slightly faster to get back in step with the picture.
    hurry: Hurry,
    /// The frame played just before the front of `pcm`.
    last: [f32; 2],
    /// For an output that isn't at 48 kHz: its rate, the resampler, and the frames played before `pcm`.
    resampler: Option<(u32, crate::mic::Kernel, VecDeque<[f32; 2]>)>,
    /// What went out last, up to 10 ms, for the microphone's echo canceller.
    played: Vec<f32>,
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Hurry { #[default] No, Yes, /// Until the read position is back on a sample.
    Ending }
/// A jittery path ran the queue dry again and again, and each late burst then played out at once
/// and ran dry again: sound that pulsed (owner, 2026-12-11, seen on Android first). After a second
/// run-dry within 10 s the queue holds 20 ms more before playing on, up to 60 ms; every 30 s
/// without one gives 10 ms back. The Android client does the same.
const RESERVE_STEP_MS: u32 = 20;
const RESERVE_MAX_MS: u32 = 60;
/// A gap is filled for up to 40 ms, the last 10 of them fading out.
const GUESSES: u32 = 4;
/// 1% is about a sixth of a semitone.
const HURRY: f64 = 1.01;
/// What stays queued at the lowest point when catching up. More for a minute after the queue ran
/// dry, as another pause is then likely.
const KEEP_MS: u32 = 10;
const KEEP_AFTER_DRY_MS: u32 = 30;
/// Late sound under this much over what is kept isn't worth a change of speed.
const LATE_MS: u32 = 10;
/// Fades of 5 ms.
const FADE: usize = 240;

/// The codec's guess at the packet after the last one decoded; `n` counts from 0 within a gap.
fn guess(decoder: &mut opus::Decoder, n: u32) -> Option<[f32; PACKET * 2]> {
    let mut pcm = [0f32; PACKET * 2];
    decoder.decode_float(&[], &mut pcm, false).ok().filter(|n| *n == PACKET)?;
    let last = n + 1 >= GUESSES;
    let volume = volume();
    for (i, s) in pcm.iter_mut().enumerate() {
        *s *= volume * if last { 1. - (i / 2) as f32 / PACKET as f32 } else { 1. };
    }
    Some(pcm)
}
/// The volume set here as a factor, 0 while muted.
fn volume() -> f32 {
    if MUTED.load(Ordering::Relaxed) { return 0.; }
    (VOLUME.load(Ordering::Relaxed).min(100) as f32 / 100.).powi(2)
}
impl Buffer {
    fn count_dry(&mut self, rate: u32) {
        let now = self.rendered_frames;
        self.before_dry = Some((self.reserve_ms, self.last_dry));
        if self.last_dry.is_some_and(|t| now - t < rate as u64 * 10) {
            self.reserve_ms = (self.reserve_ms + RESERVE_STEP_MS).min(RESERVE_MAX_MS);
        }
        self.last_dry = Some(now);
        self.calm_from = now;
    }
    /// The queue is empty: plays the codec's guess for a while. Returns false once there is none.
    fn fill_gap(&mut self, rate: u32) -> bool {
        if self.guessed >= GUESSES { return false; }
        let Some(decoder) = self.decoder.clone() else { return false };
        // Held only while a packet is being decoded; the output never waits for it.
        let Ok(mut decoder) = decoder.try_lock() else { return false };
        let Some(pcm) = guess(&mut decoder, self.guessed) else { return false };
        if self.guessed == 0 { self.count_dry(rate); }
        self.guess(&pcm);
        true
    }
    fn guess(&mut self, pcm: &[f32]) {
        self.guessed += 1;
        self.guesses += 1;
        self.faded = self.guessed >= GUESSES;
        self.pcm.extend(pcm);
    }
    fn ran_dry(&mut self, rate: u32) {
        if self.guessed == 0 { self.count_dry(rate); }
        self.playing = false;
        self.refilling = self.reserve_ms > 0;
        (self.hurry, self.position) = (Hurry::No, 0.);
    }
    /// The host had been silent: the queue ran dry for lack of sound, not on a jittery path, so
    /// that run-dry doesn't count.
    fn after_pause(&mut self) {
        if self.playing && self.guessed == 0 { return; }
        if let Some((reserve, last)) = self.before_dry.take() {
            (self.reserve_ms, self.last_dry) = (reserve, last);
            self.refilling = !self.playing && reserve > 0;
        }
    }
    fn calm(&mut self, rate: u32) {
        if self.reserve_ms > 0 && self.rendered_frames - self.calm_from >= rate as u64 * 30 {
            self.reserve_ms = self.reserve_ms.saturating_sub(10);
            self.calm_from = self.rendered_frames;
        }
    }
    fn queued_ms(&self) -> u32 { (self.pcm.len() / 2 / 48) as u32 }
    /// What catching up leaves in the queue.
    fn keep_ms(&self, rate: u32) -> u32 {
        let lately = self.last_dry.is_some_and(|t| self.rendered_frames - t < rate as u64 * 60);
        (if lately { KEEP_AFTER_DRY_MS } else { KEEP_MS }).max(self.reserve_ms).max(KEEP_MS + self.spare_ms)
    }
    /// After a pause on the network the sound that piled up made everything after it late, until the
    /// next gap. Once a second: whether some of the queue was never needed.
    fn catch_up(&mut self, rate: u32) {
        self.low = self.low.min(self.pcm.len());
        if self.rendered_frames - self.low_from < rate as u64 { return; }
        let (low, keep) = ((self.low / 2 / 48) as u32, self.keep_ms(rate));
        self.hurry = match self.hurry {
            Hurry::Yes if low <= keep => Hurry::Ending,
            Hurry::No if low > keep + LATE_MS => Hurry::Yes,
            other => other,
        };
        self.low = self.pcm.len();
        self.low_from = self.rendered_frames;
    }
    fn push(&mut self, samples: &[f32]) {
        self.guessed = 0;
        self.pushed_frames += (samples.len() / 2) as u64;
        // Silence is the first thing to leave out when late: nobody hears that.
        if self.hurry == Hurry::Yes && samples.iter().all(|s| s.abs() < 1e-4)
            && self.queued_ms() > self.keep_ms(48_000) + LATE_MS + 10 {
            self.dropped_frames += (samples.len() / 2) as u64;
            return;
        }
        let from = self.pcm.len();
        self.pcm.extend(samples.iter().copied());
        if std::mem::take(&mut self.faded) {
            for (i, s) in self.pcm.range_mut(from..).take(FADE * 2).enumerate() { *s *= (i / 2) as f32 / FADE as f32; }
        }
        while self.pcm.len() > MAX_SAMPLES {
            self.dropped_frames += 1;
            self.pcm.pop_front();
            self.pcm.pop_front();
        }
    }
    fn frame(&mut self, rate: u32) -> [f32; 2] {
        let out = self.next(rate);
        if crate::mic::clean::listening() {
            self.played.push((out[0] + out[1]) * 0.5);
            if self.played.len() >= (rate / 100) as usize {
                crate::mic::clean::played(rate, std::mem::take(&mut self.played));
            }
        }
        out
    }
    fn next(&mut self, rate: u32) -> [f32; 2] {
        self.rendered_frames += 1;
        if self.refilling {
            if self.queued_ms() < self.reserve_ms { return [0.; 2]; }
            self.refilling = false;
        }
        if rate != 48_000 { self.resample_to(rate); }
        // The resampler also looks at frames after the one it plays.
        let ahead = self.resampler.as_ref().map_or(2, |(_, kernel, _)| kernel.taps / 2 + 1);
        if self.pcm.len() < ahead * 2 && !(self.playing && self.fill_gap(rate)) {
            if self.playing { self.ran_dry(rate); }
            return [0.; 2];
        }
        if !self.started {
            // What piled up while the output opened was never heard, so it can go at once.
            self.started = true;
            let extra = (self.pcm.len() / 2).saturating_sub(48 * (KEEP_MS + LATE_MS) as usize);
            self.pcm.drain(..extra * 2);
            self.dropped_frames += extra as u64;
        }
        if !self.playing { (self.playing, self.low, self.low_from) = (true, self.pcm.len(), self.rendered_frames); }
        self.calm(rate);
        let t = self.position as f32;
        let at = |i: usize| [self.pcm[i * 2], self.pcm[i * 2 + 1]];
        let (a, b) = (at(0), at(1));
        let out = if let Some((_, kernel, past)) = &self.resampler {
            let (from, to, part) = kernel.around(self.position);
            let mut out = [0f32; 2];
            let near = past.iter().copied().chain((0..).map(at));
            for ((a, b), s) in from.iter().zip(to).zip(near) {
                let weight = a + (b - a) * part;
                out[0] += s[0] * weight;
                out[1] += s[1] * weight;
            }
            out
        } else if self.hurry == Hurry::No || self.pcm.len() < 6 {
            [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
        } else {
            // A straight line between samples would dull and brighten high notes in turn.
            let (z, c) = (self.last, at(2));
            std::array::from_fn(|i| curve(z[i], a[i], b[i], c[i], t))
        };
        if out[0].abs().max(out[1].abs()) > 0.01 { self.audible_frames += 1; }
        self.position += 48_000.0 / rate as f64 * if self.hurry == Hurry::No { 1. } else { HURRY };
        while self.position >= 1.0 && self.pcm.len() >= 2 {
            self.last = [self.pcm.pop_front().unwrap(), self.pcm.pop_front().unwrap()];
            self.position -= 1.;
            if let Some((_, _, past)) = &mut self.resampler { past.pop_front(); past.push_back(self.last); }
            if self.hurry == Hurry::Ending && self.position < 0.02 {
                self.hurry = Hurry::No;
                if rate == 48_000 { self.position = 0.; }
            }
        }
        self.catch_up(rate);
        out
    }
    fn resample_to(&mut self, rate: u32) {
        if self.resampler.as_ref().is_some_and(|(r, ..)| *r == rate) { return; }
        let kernel = crate::mic::Kernel::new(48_000, rate);
        let past = std::iter::repeat_n([0.; 2], kernel.taps / 2 - 1).collect();
        self.resampler = Some((rate, kernel, past));
    }
}
/// The point at `t` between `a` and `b` on a smooth curve through all four.
fn curve(z: f32, a: f32, b: f32, c: f32, t: f32) -> f32 {
    a + 0.5 * t * (b - z + t * (2. * z - 5. * a + 4. * b - c + t * (3. * (a - b) + c - z)))
}
/// Stream audio muted on this computer only. What still arrives plays as silence; hosts stop
/// sending it ([`audible`]).
pub static MUTED: AtomicBool = AtomicBool::new(false);
/// Stream volume on this computer, 0 to 100. Applied to the decoded sound before it plays.
pub static VOLUME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
/// Whether the stream's sound is heard here. The host is told, and sends none while it isn't.
pub fn audible() -> bool { !MUTED.load(Ordering::Relaxed) && VOLUME.load(Ordering::Relaxed) > 0 }
pub struct Audio {
    decoder: Decoder,
    buffer: Arc<Mutex<Buffer>>,
    _stream: Option<cpal::Stream>,
    #[cfg(target_os = "linux")]
    pulse: Option<pulse::Output>,
    failed: Arc<AtomicBool>,
    /// The device it plays on, where [`default_output`] knows one.
    device: Option<String>,
    output: String,
    received_packets: u64,
    decode_errors: u64,
}
/// The desktop's sound service has worked since Secpar started.
#[cfg(target_os = "linux")]
static HAD_SERVICE: AtomicBool = AtomicBool::new(false);
impl Audio {
    pub fn new() -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        return Self::open_desktop_service().inspect(|_| HAD_SERVICE.store(true, Ordering::Relaxed)).or_else(|pulse| {
            // The service is restarting. Taking the sound card meanwhile would keep it from coming back.
            if HAD_SERVICE.load(Ordering::Relaxed) { return Err(pulse); }
            Self::open_cpal().map_err(|alsa| format!("{pulse}. {alsa}"))
        });
        #[cfg(not(target_os = "linux"))]
        Self::open_cpal()
    }
    #[cfg(target_os = "linux")]
    fn open_desktop_service() -> Result<Self, String> {
        let (decoder, buffer) = queue()?;
        let pulse = pulse::Output::open(buffer.clone())?;
        Ok(Self {
            decoder, buffer, _stream: None, pulse: Some(pulse),
            failed: Arc::new(AtomicBool::new(false)), device: None, output: "PulseAudio / PipeWire desktop default".into(),
            received_packets: 0, decode_errors: 0,
        })
    }
    fn open_cpal() -> Result<Self, String> {
        let device = host()
            .default_output_device()
            .ok_or("No audio output device")?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("No usable audio output format: {e}"))?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        if config.channels == 0 || config.sample_rate == 0 {
            return Err("Invalid audio output format".into());
        }
        let output = format!("{} · {} Hz · {} channels", device.description()
            .map(|d| d.name().to_owned()).unwrap_or_else(|_| "System default".into()),
            config.sample_rate, config.channels);
        #[cfg(test)]
        eprintln!("Output format: {format}, channels {}, rate {}, buffer {:?}",config.channels,config.sample_rate,config.buffer_size);
        let mut opened = Err("No usable audio output format".into());
        for rate in rates(config.sample_rate, cfg!(target_os = "macos")) {
            opened = Self::open_at(&device, cpal::StreamConfig { sample_rate: rate, ..config.clone() }, format, &output);
            if opened.is_ok() { break; }
        }
        opened
    }
    fn open_at(device: &cpal::Device, config: cpal::StreamConfig, format: cpal::SampleFormat, output: &str) -> Result<Self, String> {
        let (decoder, buffer) = queue()?;
        if config.sample_rate != 48_000 { buffer.lock().unwrap().resample_to(config.sample_rate); }
        let failed = Arc::new(AtomicBool::new(false));
        let stream = match format {
            cpal::SampleFormat::I8 => build::<i8>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::I16 => build::<i16>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::I24 => build::<cpal::I24>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::I32 => build::<i32>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::I64 => build::<i64>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::U8 => build::<u8>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::U16 => build::<u16>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::U24 => build::<cpal::U24>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::U32 => build::<u32>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::U64 => build::<u64>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::F32 => build::<f32>(&device, &config, buffer.clone(), failed.clone()),
            cpal::SampleFormat::F64 => build::<f64>(&device, &config, buffer.clone(), failed.clone()),
            _ => return Err(format!("Unsupported audio output format: {format}")),
        }
        .map_err(|e| format!("Could not open audio output: {e}"))?;
        stream.play().map_err(|_| "Could not start audio output")?;
        Ok(Self {
            decoder,
            buffer,
            _stream: Some(stream),
            #[cfg(target_os = "linux")]
            pulse: None,
            failed,
            device: device_id(device),
            output: output.into(),
            received_packets: 0,
            decode_errors: 0,
        })
    }
    pub fn failed(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.pulse.as_ref().is_some_and(pulse::Output::failed) { return true; }
        self.failed.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    pub fn fail(&self) { self.failed.store(true, Ordering::Relaxed); }
    /// Frames the device has taken so far.
    pub fn rendered(&self) -> u64 { self.buffer.lock().unwrap().rendered_frames }
    pub fn device(&self) -> Option<&str> { self.device.as_deref() }
    /// One without a device, for tests.
    #[cfg(test)]
    pub fn silent() -> Self {
        let (decoder, buffer) = queue().unwrap();
        Audio { decoder, buffer, _stream: None, #[cfg(target_os = "linux")] pulse: None, failed: Default::default(),
            device: None, output: "none".into(), received_packets: 0, decode_errors: 0 }
    }
    /// Counts only; never includes captured audio, credentials, or remote addresses.
    pub fn details(&self) -> String {
        let b = self.buffer.lock().unwrap();
        format!("Output: {}\nPackets received: {}\nDecode errors: {}\nFrames decoded: {}\nFrames rendered: {}\nAudible frames rendered: {}\nFrames dropped: {}\nGaps filled: {} ms\nFrames queued: {}",
            self.output, self.received_packets, self.decode_errors, b.pushed_frames,
            b.rendered_frames, b.audible_frames, b.dropped_frames, b.guesses * 10, b.pcm.len()/2)
    }
    /// One line for the connection log: where the sound goes and whether it got there.
    pub fn summary(&self) -> String {
        let b = self.buffer.lock().unwrap();
        format!("packets {} errors {} decoded {} rendered {} audible {} dropped {} filled {} ms queued {} ms reserve {} ms",
            self.received_packets, self.decode_errors, b.pushed_frames, b.rendered_frames, b.audible_frames, b.dropped_frames, b.guesses * 10, b.queued_ms(), b.reserve_ms)
    }
    /// The output device line, for the log when the output opens.
    pub fn output_name(&self) -> &str { &self.output }
    pub fn packet(&mut self, sound: &Sound) {
        self.received_packets += 1;
        // The output takes the queue first and only then tries the decoder, so this order can't lock up.
        let mut decoder = self.decoder.lock().unwrap();
        // Of the lost packets, those the output already guessed aren't played again.
        let done = {
            let mut buffer = self.buffer.lock().unwrap();
            buffer.spare_ms = if sound.twice { 10 } else { 0 };
            if sound.after_pause { buffer.after_pause(); }
            // Nothing to join up with before the first sound, or once the gap has gone silent.
            if buffer.playing { buffer.guessed } else { GUESSES }
        };
        for n in done..sound.lost.min(GUESSES) {
            // Only a longer gap fades out.
            let Some(pcm) = guess(&mut decoder, if sound.lost > GUESSES { n } else { 0 }) else { break };
            let mut buffer = self.buffer.lock().unwrap();
            buffer.guess(&pcm);
            buffer.faded &= sound.lost > GUESSES;
        }
        let mut pcm = [0f32; 5760 * 2];
        let Ok(n) = decoder.decode_float(&sound.opus, &mut pcm, false) else { self.decode_errors += 1; return };
        let v = volume();
        if v < 1. { pcm[..n * 2].iter_mut().for_each(|s| *s *= v); }
        self.buffer.lock().unwrap().push(&pcm[..n * 2]);
    }
}
/// The rates to open an output at, best first. macOS itself turns 48 kHz into what the device plays,
/// also when that changes later.
fn rates(device: u32, system_converts: bool) -> Vec<u32> {
    if system_converts && device != 48_000 { vec![48_000, device] } else { vec![device] }
}
/// The system's sound devices. On Windows cpal keeps one COM object for good, but each of its threads ends COM
/// as it goes. After the last one Windows can unload that object's library, and the next call crashes, so COM
/// stays on from the first use.
pub(crate) fn host() -> cpal::Host {
    #[cfg(windows)]
    {
        static COM: std::sync::Once = std::sync::Once::new();
        // SAFETY: no arguments; never given back, so it lasts as long as the app.
        COM.call_once(|| drop(unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() }));
    }
    cpal::default_host()
}
fn device_id(device: &cpal::Device) -> Option<String> {
    // On Linux the sound service moves the stream by itself.
    if cfg!(target_os = "linux") { return None; }
    device.id().ok().map(|id| id.1)
}
/// The device the system plays on now.
pub fn default_output() -> Option<String> {
    device_id(&host().default_output_device()?)
}
fn queue() -> Result<(Decoder, Arc<Mutex<Buffer>>), String> {
    let decoder = Arc::new(Mutex::new(opus::Decoder::new(48_000, opus::Channels::Stereo).map_err(|_| "Could not start Opus decoder")?));
    let buffer = Buffer { decoder: Some(decoder.clone()), ..Default::default() };
    Ok((decoder, Arc::new(Mutex::new(buffer))))
}
fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    buffer: Arc<Mutex<Buffer>>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let channels = config.channels as usize;
    let rate = config.sample_rate;
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            let mut buffer = buffer.lock().unwrap();
            for frame in data.chunks_mut(channels) {
                let stereo = buffer.frame(rate);
                for (ch, sample) in frame.iter_mut().enumerate() {
                    let value = if channels == 1 {
                        (stereo[0] + stereo[1]) * 0.5
                    } else {
                        match ch {
                            0 => stereo[0],
                            1 => stereo[1],
                            _ => 0.0,
                        }
                    };
                    *sample = T::from_sample(value);
                }
            }
        },
        move |_| { failed.store(true, Ordering::Relaxed); },
        None,
    )
}
#[cfg(test)]
fn sound(opus: &[u8]) -> Sound { Sound { opus: opus.to_vec(), after_pause: false, lost: 0, twice: false } }
#[cfg(test)]
mod tests {
    use super::*;
    /// A minute or more of music over a network that loses packets and stalls, through the real
    /// codec, packets and queue; the output takes 10 ms at a time.
    #[derive(Default)]
    struct Network { loss: u32, in_a_row: u32, stalls: Vec<u64>, seconds: u64, twice: bool }
    struct Heard { silent_ms: u64, guessed_ms: u64, late_ms: Vec<u32>, loudest_step: f32, reserve_ms: u32 }
    impl Network {
        fn play(&self) -> Heard {
            use secpar_stream::sound::{packet, pieces, Order};
            let (decoder, buffer) = queue().unwrap();
            let mut player = Audio { decoder, buffer, ..Audio::silent() };
            let mut encoder = opus::Encoder::new(48000, opus::Channels::Stereo, opus::Application::LowDelay).unwrap();
            encoder.set_bitrate(opus::Bitrate::Bits(128_000)).unwrap();
            let (mut random, mut losing) = (7u64, 0u32);
            let mut dice = move || { random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (random >> 33) as u32 };
            let (mut order, mut before) = (Order::default(), None::<Vec<u8>>);
            // (arrival in ms, number, header flags, packet); the output runs 5 ms after the capture.
            let mut air = std::collections::VecDeque::new();
            let mut heard = Heard { silent_ms: 0, guessed_ms: 0, late_ms: vec![], loudest_step: 0., reserve_ms: 0 };
            let (mut quiet, mut last) = (0u64, 0f32);
            for n in 0..self.seconds * 100 {
                let pcm: Vec<f32> = (0..480).flat_map(|i| {
                    let t = (n * 480 + i) as f32 % 48000. / 48000.;
                    [(t * 220. * std::f32::consts::TAU).sin() * 0.2 + (t * 330. * std::f32::consts::TAU).sin() * 0.1; 2]
                }).collect();
                let plain = [&(n * 10_000).to_be_bytes()[..], &encoder.encode_vec_float(&pcm, 1100).unwrap()].concat();
                let (flags, wire) = packet(&plain, before.as_deref().filter(|_| self.twice));
                if losing == 0 && dice() % 1000 < self.loss { losing = self.in_a_row.max(1); }
                if losing > 0 { losing -= 1; } else {
                    let at = n * 10 + dice() as u64 % 3;
                    let held = self.stalls.iter().find(|s| (**s..**s + 150).contains(&at)).map_or(at, |s| s + 150);
                    air.push_back((held, n as u32, flags, wire.into_owned()));
                }
                before = Some(plain);
                while air.front().is_some_and(|p| p.0 <= n * 10 + 5) {
                    let (_, number, flags, wire) = air.pop_front().unwrap();
                    let (spare, own) = pieces(number, flags, &wire).unwrap();
                    for piece in spare.into_iter().chain([own]) {
                        let Some(place) = order.place(piece.number, piece.capture_us) else { continue };
                        player.packet(&Sound { opus: piece.opus.to_vec(), after_pause: place.after_pause, lost: place.lost, twice: self.twice });
                    }
                }
                let mut b = player.buffer.lock().unwrap();
                for _ in 0..480 {
                    let v = b.frame(48000)[0];
                    if n > 10 { heard.loudest_step = heard.loudest_step.max((v - last).abs()); }
                    last = v;
                    quiet = if v == 0. { quiet + 1 } else { 0 };
                    if quiet == 48 && n > 10 { heard.silent_ms += 1; quiet = 0; }
                }
                if n % 100 == 99 { heard.late_ms.push(b.queued_ms()); }
                (heard.reserve_ms, heard.guessed_ms) = (b.reserve_ms, b.guesses * 10);
            }
            heard
        }
    }
    /// Threads that ask for the sound output and end, one after the other: this crashed on Windows.
    #[cfg(windows)]
    #[test]
    fn sound_threads_can_come_and_go() {
        for _ in 0..50 {
            std::thread::spawn(default_output).join().unwrap();
        }
    }
    #[test]
    fn single_lost_packets_leave_no_silence() {
        for loss in [10, 30] {
            let once = Network { loss, seconds: 60, ..Default::default() }.play();
            let twice = Network { loss, seconds: 60, twice: true, ..Default::default() }.play();
            eprintln!("{}% loss: {} ms guessed a minute, {} ms when sent twice", loss / 10, once.guessed_ms, twice.guessed_ms);
            assert_eq!((once.silent_ms, twice.silent_ms), (0, 0));
            assert!(twice.guessed_ms * 5 < once.guessed_ms);
            assert!(twice.late_ms[5..].iter().all(|ms| *ms <= 40), "{:?}", twice.late_ms);
            assert!(twice.loudest_step < 0.05, "no clicks: {}", twice.loudest_step);
        }
    }
    #[test]
    fn a_long_run_of_lost_packets_fades_out_and_back_in() {
        let heard = Network { loss: 2, in_a_row: 10, seconds: 60, twice: true, ..Default::default() }.play();
        eprintln!("10 lost in a row: {} ms silent, loudest step {}", heard.silent_ms, heard.loudest_step);
        assert!(heard.silent_ms > 0 && heard.loudest_step < 0.05, "{} {}", heard.silent_ms, heard.loudest_step);
    }
    #[test]
    fn sound_that_piled_up_catches_up_and_then_keeps_its_pace() {
        let clean = Network { seconds: 20, ..Default::default() }.play();
        assert!(clean.silent_ms == 0 && clean.late_ms.iter().all(|ms| *ms <= 20), "{:?}", clean.late_ms);
        let once = Network { stalls: vec![10_000], seconds: 90, ..Default::default() }.play();
        eprintln!("one 150 ms pause: {:?}, step {}", once.late_ms, once.loudest_step);
        assert!(once.late_ms[11] > 100 && once.late_ms[26..].iter().all(|ms| *ms <= 45));
        assert!(*once.late_ms.last().unwrap() <= 25, "a calm minute later");
        assert!(once.loudest_step < 0.05, "no clicks: {}", once.loudest_step);
        let minutely = Network { stalls: (0..5).map(|n| 10_000 + n * 60_000).collect(), seconds: 300, ..Default::default() }.play();
        eprintln!("one pause a minute: {} ms silent a minute, {} ms late", minutely.silent_ms / 5, minutely.late_ms.iter().sum::<u32>() / 300);
        let often = Network { stalls: (0..10).map(|n| 10_000 + n * 6_000).collect(), seconds: 72, ..Default::default() }.play();
        assert_eq!(often.reserve_ms, RESERVE_MAX_MS);
    }
    #[test]
    fn a_slow_opening_output_does_not_start_late() {
        let mut b = Buffer::default();
        for n in 0..12 { b.push(&[0.1 + n as f32 * 0.01; 960]); }
        assert!((b.frame(48000)[0] - 0.2).abs() < 1e-6, "starts at the newest 20 ms");
        assert_eq!(b.queued_ms(), 19);
    }
    #[test]
    fn late_sound_leaves_out_silence_first() {
        let mut b = Buffer { started: true, ..Default::default() };
        b.push(&vec![0.5; 48 * 150 * 2]);
        // steady: 10 ms in, 10 ms out, 140 ms never needed
        for _ in 0..150 { for _ in 0..480 { b.frame(48000); } b.push(&[0.5; 960]); }
        assert_eq!(b.hurry, Hurry::Yes);
        for _ in 0..30 { for _ in 0..480 { b.frame(48000); } b.push(&[0.; 960]); }
        assert!((20..=45).contains(&b.queued_ms()), "{}", b.queued_ms());
        for _ in 0..300 { for _ in 0..480 { b.frame(48000); } b.push(&[0.5; 960]); }
        assert_eq!((b.hurry, b.position), (Hurry::No, 0.), "back on the samples, at the normal speed");
        assert!(b.last_dry.is_none());
    }
    #[test]
    fn queue_is_bounded_and_underruns_are_silent() {
        let mut b = Buffer::default();
        assert_eq!(b.frame(48000), [0., 0.]);
        b.push(&vec![0.5; MAX_SAMPLES * 3]);
        assert_eq!(b.pcm.len(), MAX_SAMPLES);
        assert_eq!(b.frame(48000), [0.5, 0.5]);
    }
    #[test]
    fn a_jittery_queue_holds_a_little_more_before_playing_on() {
        let mut b = Buffer::default();
        let dry = |b: &mut Buffer| { b.push(&[0.5; 20]); for _ in 0..12 { b.frame(48000); } };
        dry(&mut b);
        assert_eq!(b.reserve_ms, 0, "one run-dry changes nothing");
        dry(&mut b);
        assert_eq!(b.reserve_ms, 20);
        // 10 ms queued is under the 20 ms reserve: silence until enough has arrived
        b.push(&[0.5; 960]);
        assert_eq!(b.frame(48000), [0., 0.]);
        b.push(&[0.5; 1200]);
        assert_eq!(b.frame(48000), [0.5, 0.5]);
        // 30 s of steady sound gives 10 ms back
        for _ in 0..3_100 { b.push(&[0.5; 960]); for _ in 0..480 { b.frame(48000); } }
        assert!(b.reserve_ms < 20);
    }
    #[test]
    fn a_silent_host_does_not_grow_the_reserve() {
        let mut b = Buffer::default();
        for _ in 0..20 {
            b.after_pause();
            b.push(&[0.5; 2880]); // 20 ms lead-in and the first sound
            assert_eq!(b.frame(48000), [0.5, 0.5], "plays at once");
            for _ in 0..48_000 { b.frame(48000); }
        }
        b.after_pause();
        assert_eq!(b.reserve_ms, 0);
        // a pause that the queue outlived changes nothing
        b.push(&[0.5; 960]);
        b.frame(48000);
        b.after_pause();
        assert!(b.playing);
    }
    #[test]
    fn other_rates_keep_the_tone_and_add_none() {
        for (rate, hertz) in [(44_100, 440.), (44_100, 10_000.), (96_000, 1_000.), (96_000, 15_000.), (24_000, 1_000.)] {
            let (mut b, mut out, mut sent) = (Buffer::default(), Vec::new(), 0);
            for _ in 0..100 {
                let pcm: Vec<f32> = (sent..sent + 480).flat_map(|i| {
                    let s = (i as f64 * hertz * std::f64::consts::TAU / 48_000.).sin() as f32 * 0.5;
                    [s, -s]
                }).collect();
                sent += 480;
                b.push(&pcm);
                if sent > 960 { for _ in 0..rate / 100 { out.push(b.frame(rate)); } }
            }
            assert!(out.iter().all(|s| s[0] == -s[1]), "left and right stay apart");
            let out: Vec<f64> = out[rate as usize / 10..rate as usize * 9 / 10].iter().map(|s| s[0] as f64).collect();
            let turn = |i: usize| i as f64 * hertz * std::f64::consts::TAU / rate as f64;
            let part = |f: fn(f64) -> f64| 2. * out.iter().enumerate().map(|(i, s)| s * f(turn(i))).sum::<f64>() / out.len() as f64;
            let (x, y) = (part(f64::sin), part(f64::cos));
            let level = (x * x + y * y).sqrt();
            assert!((0.49..=0.51).contains(&level), "{hertz} Hz at {rate} came out at {level}");
            let rest = (out.iter().enumerate().map(|(i, s)| (s - x * turn(i).sin() - y * turn(i).cos()).powi(2)).sum::<f64>() / out.len() as f64).sqrt();
            assert!(rest < 0.005, "{hertz} Hz at {rate} got {rest} of rasp");
        }
    }
    #[test]
    fn another_rate_runs_dry_and_plays_on() {
        let mut b = Buffer::default();
        for _ in 0..3 {
            b.push(&[0.5; 960]);
            for _ in 0..600 { b.frame(44_100); }
            assert_eq!(b.frame(44_100), [0., 0.]);
        }
        b.push(&vec![0.5; 48 * 80 * 2]);
        for _ in 0..200 { b.frame(44_100); }
        assert!((b.frame(44_100)[0] - 0.5).abs() < 0.01);
    }
    #[test]
    fn only_a_system_that_converts_is_asked_for_48_khz() {
        assert_eq!(rates(44_100, true), [48_000, 44_100]);
        assert_eq!(rates(48_000, true), [48_000]);
        assert_eq!(rates(44_100, false), [44_100]);
    }
}

#[cfg(test)]
mod codec_tests {
    #[test]
    fn decodes_the_hosts_ten_millisecond_opus_format() {
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Stereo, opus::Application::LowDelay).unwrap();
        let input: Vec<f32> = (0..480)
            .flat_map(|i| {
                let s = (i as f32 * std::f32::consts::TAU * 1000. / 48000.).sin() * 0.2;
                [s, s]
            })
            .collect();
        let mut packet = [0; 1100];
        let n = encoder.encode_float(&input, &mut packet).unwrap();
        let mut decoder = opus::Decoder::new(48000, opus::Channels::Stereo).unwrap();
        let mut output = [0.; 960];
        assert_eq!(
            decoder
                .decode_float(&packet[..n], &mut output, false)
                .unwrap(),
            480
        );
        assert!(output.iter().any(|s| s.abs() > 0.01));
    }
}

#[cfg(all(test,target_os="linux"))]
mod device_tests {
    use super::*;
    #[test]
    #[ignore = "Requires isolated unavailable Pulse service and synthetic ALSA null PCM"]
    fn missing_desktop_service_can_fall_back_to_alsa() {
        assert_eq!(std::env::var("SECPAR_AUDIO_REVIEW").as_deref(), Ok("1"));
        let player = Audio::new().expect("ALSA compatibility output must remain available");
        assert!(player.pulse.is_none(), "Unavailable desktop service must not mask ALSA fallback");
        assert!(player._stream.is_some());
    }
    #[test]
    #[ignore = "Requires isolated Pulse service and deliberately broken ALSA configuration"]
    fn desktop_service_plays_when_default_alsa_format_is_unavailable() {
        assert_eq!(std::env::var("SECPAR_AUDIO_REVIEW").as_deref(), Ok("1"));
        assert!(Audio::open_cpal().is_err(), "Fixture must reproduce ALSA output initialization failure");
        let mut player = Audio::new().expect("Desktop sound service must bypass broken ALSA default");
        assert!(player.pulse.is_some(), "Must actually exercise desktop-service output");
        let mut encoder = opus::Encoder::new(48000, opus::Channels::Stereo, opus::Application::LowDelay).unwrap();
        let mut packet = [0; 1100];
        for block in 0..200 {
            if block == 100 { std::thread::sleep(std::time::Duration::from_millis(600)); }
            let pcm: Vec<f32> = (0..480).flat_map(|i| {
                let value = ((block*480+i) as f32 * std::f32::consts::TAU * 880. / 48000.).sin()*0.2;
                [value,value]
            }).collect();
            let n = encoder.encode_float(&pcm, &mut packet).unwrap();
            player.packet(&sound(&packet[..n]));
            std::thread::sleep(std::time::Duration::from_millis(10));
            assert!(!player.failed(), "Desktop sound service failed");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(player.decode_errors, 0);
        assert_eq!(player.buffer.lock().unwrap().pushed_frames, 96000);
        assert!(player.buffer.lock().unwrap().audible_frames > 90000, "The sound service did not take the sound");
        eprintln!("{}", player.details());
    }
    /// Explicit isolated-container gate: no physical audio devices or microphone are mounted.
    #[test]
    #[ignore = "Requires the isolated virtual-output audio review container"]
    fn renders_opus_through_system_audio_output() {
        assert_eq!(std::env::var("SECPAR_AUDIO_REVIEW").as_deref(),Ok("1"));
        let mut player=Audio::open_cpal().expect("ALSA compatibility output must open");
        player.packet(&sound(&[3])); // Opus code-3 TOC without its required frame-count byte.
        assert_eq!(player.decode_errors, 1, "Malformed Opus must be visible in diagnostics");
        let mut encoder=opus::Encoder::new(48000,opus::Channels::Stereo,opus::Application::LowDelay).unwrap();
        let mut packet=[0u8;1100];
        for block in 0..200 {
            let samples:Vec<f32>=(0..480).flat_map(|i| {
                let value=((block*480+i) as f32*std::f32::consts::TAU*880./48000.).sin()*0.2;
                [value,value]
            }).collect();
            let size=encoder.encode_float(&samples,&mut packet).unwrap();
            player.packet(&sound(&packet[..size]));
            std::thread::sleep(std::time::Duration::from_millis(10));
            assert!(!player.failed(),"Audio callback failed");
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!player.failed());
        let buffer=player.buffer.lock().unwrap();
        eprintln!("Generated audio: pushed {}, dropped {}, rendered {}, audible {}, queued {}",buffer.pushed_frames,buffer.dropped_frames,buffer.rendered_frames,buffer.audible_frames,buffer.pcm.len());
        assert!(buffer.audible_frames>48000,"Output callback did not consume the generated audio");
        drop(buffer);
        let details = player.details();
        assert!(details.contains("Packets received: 201"));
        assert!(details.contains("Decode errors: 1"));
        assert!(details.contains("Frames decoded: 96000"));
    }
}
