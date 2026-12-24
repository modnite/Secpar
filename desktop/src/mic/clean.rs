//! Takes the stream's own sound (played here, heard by the microphone) and background noise out of
//! the microphone, with WebRTC's audio processing. Android has this from its voice-call mode.
use super::FRAME;
use sonora::config::{EchoCanceller, HighPassFilter, MaxProcessingRate, NoiseSuppression, NoiseSuppressionLevel, Pipeline};
use sonora::{AudioProcessing, Config, StreamConfig};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Mutex;

/// 10 ms of what was played: samples a second, one channel.
type Block = (u32, Vec<f32>);
static LISTENING: AtomicBool = AtomicBool::new(false);
/// One for each microphone being cleaned: while one takes over from another, or is tested in
/// Settings during a stream, there are two.
static PLAYED: Mutex<Vec<(u64, SyncSender<Block>)>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Whether a microphone wants to know what is played. Asked for every sample.
pub(crate) fn listening() -> bool {
    LISTENING.load(Ordering::Relaxed)
}

/// 10 ms that go to the speakers now. Never waits: it runs in the sound output.
pub(crate) fn played(rate: u32, block: Vec<f32>) {
    if let Ok(to) = PLAYED.try_lock() {
        for (_, to) in to.iter() {
            let _ = to.try_send((rate, block.clone()));
        }
    }
}

/// Microphones that are a program, by the names those give them. They bring clean sound already, or
/// music that must stay as it is.
pub(crate) fn is_virtual(name: &str) -> bool {
    let name = name.to_lowercase();
    ["virtual", "cable", "voicemeeter", "vb-audio", "broadcast", "steam streaming", "krisp", "loopback", "blackhole", "soundflower", "easy effects", "easyeffects", "rnnoise", "noise", "null sink", "remap", "droidcam", "iriun", "sonar", "wave link", "stereo mix"]
        .iter()
        .any(|w| name.contains(w))
        // A word of its own: OBSBOT cameras have real microphones.
        || name.split(|c: char| !c.is_alphanumeric()).any(|w| w == "obs")
}

pub(crate) struct Clean {
    apm: AudioProcessing,
    played: Receiver<Block>,
    id: u64,
    scratch: Vec<f32>,
}

impl Clean {
    pub(crate) fn new() -> Clean {
        let (tx, played) = sync_channel(50);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut all = PLAYED.lock().unwrap_or_else(|e| e.into_inner());
        all.push((id, tx));
        LISTENING.store(true, Ordering::Relaxed);
        Clean::hearing(played, id)
    }

    fn hearing(played: Receiver<Block>, id: u64) -> Clean {
        let config = Config {
            pipeline: Pipeline { maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz, multi_channel_render: false, multi_channel_capture: false, ..Default::default() },
            high_pass_filter: Some(HighPassFilter::default()),
            echo_canceller: Some(EchoCanceller::default()),
            noise_suppression: Some(NoiseSuppression { level: NoiseSuppressionLevel::Moderate, ..Default::default() }),
            ..Default::default()
        };
        let mono = StreamConfig::new(48_000, 1);
        let apm = AudioProcessing::builder().config(config).capture_config(mono).render_config(mono).build();
        Clean { apm, played, id, scratch: Vec::new() }
    }

    /// Cleans one 20 ms frame in place.
    pub(crate) fn frame(&mut self, frame: &mut [f32]) {
        for (rate, block) in self.played.try_iter() {
            let mono = StreamConfig::new(rate, 1);
            self.scratch.resize(block.len(), 0.);
            let _ = self.apm.process_render_f32_with_config(&[&block], &mono, &mono, &mut [&mut self.scratch]);
        }
        for part in frame.chunks_exact_mut(FRAME / 2) {
            self.scratch.resize(part.len(), 0.);
            if self.apm.process_capture_f32(&[part], &mut [&mut self.scratch]).is_ok() {
                part.copy_from_slice(&self.scratch);
            }
        }
    }
}

impl Drop for Clean {
    fn drop(&mut self) {
        let mut all = PLAYED.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(id, _)| *id != self.id);
        LISTENING.store(!all.is_empty(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / (1u32 << 23) as f32 - 1.
    }

    /// Something like speech: bursts of a buzz with harmonics and breath, one pitch a syllable.
    fn speech(i: usize, seed: usize) -> f32 {
        let t = i as f32 / 48_000.;
        let syllable = (t * 4.) as usize;
        let pitch = 110. + ((syllable * 37 + seed * 91) % 90) as f32;
        let loud = ((t * 4.).fract() * std::f32::consts::PI).sin().powi(2) * if (syllable + seed) % 5 == 0 { 0. } else { 1. };
        let mut breath = (i as u32).wrapping_mul(2_654_435_761) ^ (seed as u32 * 7_919);
        breath ^= breath >> 15;
        let buzz = (1..12).map(|h| (t * pitch * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>();
        (buzz + 0.6 * noise(&mut breath)) * 0.12 * loud
    }

    fn level(x: &[f32]) -> f32 {
        10. * (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32 + 1e-12).log10()
    }

    /// The stream's sound comes back from the speakers late, quieter and coloured. The sound output
    /// asks for 40 ms at once, as PulseAudio does.
    #[test]
    fn what_the_speakers_play_goes_and_the_voice_stays() {
        let _one = super::super::ONE.lock().unwrap_or_else(|e| e.into_inner());
        for rate in [48_000u32, 44_100] {
            // Its own way in: other tests play sound too.
            let (tx, rx) = sync_channel(50);
            let mut clean = Clean::hearing(rx, u64::MAX);
            let far = |i: usize| speech(i, 7) + 0.3 * speech(i, 3);
            let delay = 48 * 90;
            let echo = |i: usize| if i < delay + 400 { 0. } else { 0.4 * far(i - delay) + 0.15 * far(i - delay - 311) };
            let (mut only_echo, mut left, mut voice, mut kept) = (vec![], vec![], vec![], vec![]);
            let mut seed = 5;
            for f in 0..1000 {
                if f % 2 == 0 {
                    for b in 0..4 {
                        let n = (rate / 100) as usize;
                        let from = (f * 2 + b) * n;
                        let _ = tx.try_send((rate, (from..from + n).map(|i| far((i as f64 * 48_000. / rate as f64) as usize)).collect()));
                    }
                }
                // The voice speaks in the last 5 seconds.
                let talks = f >= 750;
                let mut frame: Vec<f32> = (f * FRAME..(f + 1) * FRAME).map(|i| echo(i) + 0.0005 * noise(&mut seed) + if talks { speech(i, 1) } else { 0. }).collect();
                let before = frame.clone();
                clean.frame(&mut frame);
                if (500..750).contains(&f) {
                    only_echo.extend(before);
                    left.extend_from_slice(&frame);
                } else if talks {
                    voice.extend((f * FRAME..(f + 1) * FRAME).map(|i| speech(i, 1)));
                    kept.extend_from_slice(&frame);
                }
            }
            let gone = level(&only_echo) - level(&left);
            assert!(gone > 25., "{rate} Hz: only {gone:.0} dB of the echo went");
            let lost = level(&voice) - level(&kept);
            assert!(lost.abs() < 6., "{rate} Hz: the voice changed by {lost:.0} dB");
        }
    }

    #[test]
    fn steady_noise_goes_down() {
        let _one = super::super::ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut clean = Clean::new();
        let (mut seed, mut before, mut after) = (9, vec![], vec![]);
        for f in 0..300 {
            let mut frame: Vec<f32> = (0..FRAME).map(|_| 0.02 * noise(&mut seed)).collect();
            if f >= 200 { before.extend_from_slice(&frame); }
            clean.frame(&mut frame);
            if f >= 200 { after.extend_from_slice(&frame); }
        }
        let less = level(&before) - level(&after);
        assert!(less > 8., "only {less:.0} dB less noise");
    }

    /// Another microphone (one that takes over, or a test in Settings) takes nothing from this one.
    #[test]
    fn every_microphone_hears_what_is_played() {
        let _one = super::super::ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mark = |c: &Clean| c.played.try_iter().filter(|b| b.1 == [0.125]).count();
        let first = Clean::new();
        let second = Clean::new();
        played(48_000, vec![0.125]);
        assert_eq!((mark(&first), mark(&second)), (1, 1));
        drop(second);
        assert!(listening());
        played(48_000, vec![0.125]);
        assert_eq!(mark(&first), 1);
    }

    #[test]
    fn programs_that_give_clean_sound_are_known_by_name() {
        for name in ["Microphone (NVIDIA Broadcast)", "CABLE Output (VB-Audio Virtual Cable)", "VoiceMeeter Out B1", "Virtual Microphone", "OBS Audio", "Monitor (OBS)"] {
            assert!(is_virtual(name), "{name}");
        }
        for name in ["Microphone Array (Realtek(R) Audio)", "Headset Microphone (Arctis Nova 7 Wireless)", "Blue Yeti", "OBSBOT Tiny 2", "MacBook Pro Microphone"] {
            assert!(!is_virtual(name), "{name}");
        }
    }

    /// `cargo test --release cleaning_time -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn cleaning_time() {
        let mut clean = Clean::new();
        let start = std::time::Instant::now();
        for f in 0..500 {
            for b in 0..2 { played(48_000, (0..480).map(|i| speech((f * 2 + b) * 480 + i, 2)).collect()); }
            let mut frame: Vec<f32> = (0..FRAME).map(|i| speech(f * FRAME + i, 1)).collect();
            clean.frame(&mut frame);
        }
        println!("{:?} for each 20 ms", start.elapsed() / 500);
    }
}
