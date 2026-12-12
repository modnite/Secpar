//! A client's microphone on this PC (docs/stream-protocol.md, Microphone): a USB microphone made
//! with VIIPER (pad::VirtualMic) that Windows' own audio driver lists as "Secpar Microphone", fed
//! from the client's MIC packets. The voice never plays on this PC's speakers.
use crate::pad::VirtualMic;
use secpar_host_core::mic::{Jitter, Playout, FRAME};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// One session's microphone, shared with its stream's receive loop (MIC packets go here).
pub type Slot = Arc<Mutex<Option<Mic>>>;

/// Whether this PC can show a client's microphone, and if not, why (Hosting settings).
pub fn status() -> (bool, &'static str) {
    if crate::pad::mic_available() {
        (true, "Apps see it as Secpar Microphone")
    } else {
        (false, "Microphones from devices need the virtual device driver. Update or reinstall Secpar.")
    }
}

/// One client's microphone. Dropping it removes the device from Windows.
pub struct Mic {
    packets: mpsc::SyncSender<(u32, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for Mic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Mic")
    }
}

impl Mic {
    /// Adds the device (about two seconds) and starts playing into it. `device` is the client's
    /// name, shown after "Secpar Microphone".
    pub fn start(device: &str) -> Result<Mic, String> {
        let name: String = device.chars().filter(|c| c.is_alphanumeric() || " -_.'".contains(*c)).take(40).collect();
        let usb = VirtualMic::create(name.trim())?;
        let (packets, rx) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("secpar-mic".into())
                .spawn(move || play(usb, rx, &stop))
                .map_err(|_| "Could not start the microphone thread".to_string())?
        };
        crate::log::line(&format!("mic: Secpar Microphone added for {}", if name.trim().is_empty() { "a device" } else { name.trim() }));
        Ok(Mic { packets, stop, worker: Some(worker) })
    }

    /// A MIC packet's plaintext: `captureUs` u64, then one Opus packet.
    pub fn push(&self, number: u32, payload: &[u8]) {
        if payload.len() > 8 {
            let _ = self.packets.try_send((number, payload[8..].to_vec()));
        }
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        crate::log::line("mic: Secpar Microphone removed");
    }
}

/// Decodes every 20 ms on the client's packet clock; the device's own buffer absorbs the
/// difference to Windows' USB clock.
fn play(usb: VirtualMic, packets: mpsc::Receiver<(u32, Vec<u8>)>, stop: &AtomicBool) {
    let Ok(mut decoder) = opus::Decoder::new(48000, opus::Channels::Mono) else {
        crate::log::line("mic: could not start the Opus decoder");
        return;
    };
    let mut jitter = Jitter::default();
    let mut due = Instant::now();
    let mut pcm = vec![0i16; FRAME];
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if due > now {
            if let Ok((number, opus)) = packets.recv_timeout(due - now) {
                jitter.push(number, &opus);
            }
            continue;
        }
        while let Ok((number, opus)) = packets.try_recv() {
            jitter.push(number, &opus);
        }
        due += Duration::from_millis(20);
        if Instant::now() > due + Duration::from_millis(200) {
            due = Instant::now(); // held up: don't play a burst to catch up
        }
        let decoded = match jitter.tick() {
            Playout::Packet(p) => decoder.decode(&p, &mut pcm, false),
            Playout::Fec(next) => decoder.decode(&next, &mut pcm, true),
            Playout::Conceal => decoder.decode(&[], &mut pcm, false),
            // Nothing queued: send nothing, so the device plays silence and starts afresh.
            Playout::Silence => continue,
        };
        let n = decoded.unwrap_or(0).min(FRAME);
        if n > 0 {
            usb.write(&pcm[..n]);
        }
    }
    if jitter.lost > 0 {
        crate::log::line(&format!("mic: {} packets lost or late", jitter.lost));
    }
}
