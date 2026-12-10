//! A client's microphone on this computer: a PipeWire source named "Secpar Microphone" that any
//! app can pick, fed from the client's MIC packets (docs/stream-protocol.md).
//!
//! `pw-loopback` makes the pair: a sink we play into and the source apps record from. The decoded
//! audio reaches that sink through GStreamer's PipeWire element, which only ever targets it, so the
//! client's voice never plays on this computer's speakers.
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::AppSrc;
use secpar_host_core::mic::{Jitter, Playout, FRAME};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Whether this computer can show a client's microphone: PipeWire's loopback tool and the
/// GStreamer PipeWire element are both there.
pub fn available() -> bool {
    let tool = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join("pw-loopback").is_file()))
        .unwrap_or(false);
    tool && gst::init().is_ok() && gst::ElementFactory::find("pipewiresink").is_some()
}

/// The reason [available] is false, for Hosting settings.
pub fn missing() -> &'static str {
    "Microphones from devices need PipeWire (pw-loopback) and the GStreamer PipeWire plugin."
}

/// One client's microphone. Dropping it removes the source from this computer.
pub struct Mic {
    packets: mpsc::SyncSender<(u32, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    loopback: Child,
    source: String,
}

impl Mic {
    /// `device` is the client's name, shown after "Secpar Microphone" so two clients can be told apart.
    pub fn start(device: &str) -> Result<Mic, String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = format!("{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let feed = format!("secpar_mic_feed_{id}");
        let name: String = device.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).take(40).collect();
        let description = if name.trim().is_empty() { "Secpar Microphone".to_string() } else { format!("Secpar Microphone ({})", name.trim()) };
        let loopback = Command::new("pw-loopback")
            .args(["-c", "1", "-m", "[ MONO ]", "-l", "20"])
            .arg("--capture-props")
            .arg(format!("media.class=Audio/Sink node.name={feed} node.description=\"Secpar microphone feed\" audio.position=[MONO] node.virtual=true node.passive=true"))
            .arg("--playback-props")
            .arg(format!("media.class=Audio/Source node.name=secpar_mic_{id} node.description=\"{description}\" audio.position=[MONO] node.virtual=true"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Could not start PipeWire's loopback (pw-loopback)".to_string())?;
        let mut loopback = loopback;
        // The feed node must exist before the player looks for it; it never falls back elsewhere.
        std::thread::sleep(Duration::from_millis(300));
        if let Ok(Some(_)) = loopback.try_wait() {
            return Err("PipeWire's loopback (pw-loopback) stopped at once".into());
        }
        let (packets, rx) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("secpar-mic".into())
                .spawn(move || play(&feed, rx, &stop, ready_tx))
                .map_err(|_| "Could not start the microphone thread".to_string())?
        };
        let started = ready_rx.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| Err("The microphone did not start".into()));
        let mic = Mic { packets, stop, worker: Some(worker), loopback, source: format!("secpar_mic_{id}") };
        started.map(|_| mic)
    }

    /// The PipeWire node name apps record from.
    pub fn source(&self) -> &str {
        &self.source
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
        let _ = self.loopback.kill();
        let _ = self.loopback.wait();
    }
}

fn play(feed: &str, packets: mpsc::Receiver<(u32, Vec<u8>)>, stop: &AtomicBool, ready: mpsc::Sender<Result<(), String>>) {
    let setup = (|| -> Result<(gst::Pipeline, AppSrc, opus::Decoder), String> {
        gst::init().map_err(|_| "Could not initialize GStreamer")?;
        let caps = gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("rate", 48000i32)
            .field("channels", 1i32)
            .field("layout", "interleaved")
            .build();
        let src = AppSrc::builder().caps(&caps).is_live(true).format(gst::Format::Time).do_timestamp(true).build();
        src.set_max_bytes((FRAME * 2 * 10) as u64);
        let props = gst::Structure::builder("props")
            .field("node.dont-fallback", true)
            .field("node.dont-reconnect", true)
            .field("node.description", "Secpar microphone player")
            .field("media.role", "Communication")
            .build();
        let sink = gst::ElementFactory::make("pipewiresink")
            .property("target-object", feed)
            .property("stream-properties", &props)
            .build()
            .map_err(|_| "Missing the GStreamer PipeWire plugin")?;
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([src.upcast_ref(), &sink]).map_err(|_| "Could not build the microphone pipeline")?;
        gst::Element::link_many([src.upcast_ref(), &sink]).map_err(|_| "Could not link the microphone pipeline")?;
        pipeline.set_state(gst::State::Playing).map_err(|_| "Could not start the microphone pipeline")?;
        let decoder = opus::Decoder::new(48000, opus::Channels::Mono).map_err(|_| "Could not start the Opus decoder")?;
        Ok((pipeline, src, decoder))
    })();
    let (pipeline, src, mut decoder) = match setup {
        Ok(parts) => {
            let _ = ready.send(Ok(()));
            parts
        }
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let mut jitter = Jitter::default();
    let mut due = Instant::now();
    let mut pcm = vec![0i16; FRAME];
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if due > now {
            // Packets that arrive meanwhile go into the buffer straight away.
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
            due = Instant::now(); // the thread was held up: don't play a burst to catch up
        }
        let samples = match jitter.tick() {
            Playout::Packet(p) => decoder.decode(&p, &mut pcm, false),
            Playout::Fec(next) => decoder.decode(&next, &mut pcm, true),
            Playout::Conceal => decoder.decode(&[], &mut pcm, false),
            Playout::Silence => {
                pcm.fill(0);
                Ok(FRAME)
            }
        };
        let n = samples.unwrap_or_else(|_| {
            pcm.fill(0);
            FRAME
        });
        let bytes: Vec<u8> = pcm[..n.min(FRAME)].iter().flat_map(|s| s.to_le_bytes()).collect();
        if src.push_buffer(gst::Buffer::from_mut_slice(bytes)).is_err() {
            break;
        }
    }
    if jitter.lost > 0 {
        eprintln!("secpar: mic: {} packets lost or late", jitter.lost);
    }
    let _ = src.end_of_stream();
    let _ = pipeline.set_state(gst::State::Null);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays a 440 Hz tone through a real PipeWire session and records it back from the source.
    #[test]
    #[ignore = "Needs a running PipeWire session with pw-loopback and parecord"]
    fn a_tone_sent_as_mic_packets_comes_out_of_the_source() {
        let mic = Mic::start("Review laptop").unwrap();
        let mut encoder = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let file = std::env::temp_dir().join(format!("secpar-mic-review-{}.raw", std::process::id()));
        let recorder = Command::new("timeout")
            .args(["2.2", "parecord", "--device", mic.source(), "--raw", "--format=s16le", "--rate=48000", "--channels=1"])
            .arg(&file)
            .spawn()
            .unwrap();
        let start = Instant::now();
        for n in 0..100u32 {
            let pcm: Vec<i16> = (0..FRAME).map(|i| {
                let t = (n as usize * FRAME + i) as f32 / 48000.0;
                ((t * 440.0 * std::f32::consts::TAU).sin() * 8000.0) as i16
            }).collect();
            let mut packet = vec![0u8; 8];
            let mut out = [0u8; 1275];
            let len = encoder.encode(&pcm, &mut out).unwrap();
            packet.extend_from_slice(&out[..len]);
            if n % 10 != 5 {
                mic.push(n, &packet); // every tenth packet lost: FEC or concealment covers it
            }
            let due = start + Duration::from_millis(20 * (n as u64 + 1));
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        let mut recorder = recorder;
        recorder.wait().unwrap();
        let recorded = std::fs::read(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        let samples: Vec<i16> = recorded.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let loud = samples.iter().filter(|s| s.unsigned_abs() > 2000).count();
        assert!(loud > 48000 / 2, "expected about a second of tone, got {loud} loud samples of {}", samples.len());
        drop(mic);
        let sources = Command::new("pactl").args(["list", "short", "sources"]).output().unwrap();
        assert!(!String::from_utf8_lossy(&sources.stdout).contains("secpar_mic_"), "the source goes away with the Mic");
    }
}
