//! Linux: microphones as PipeWire or PulseAudio lists them, through GStreamer (already the Linux
//! client's media stack). Virtual sources made there (noise suppression, OBS, loopbacks) never
//! show up as ALSA devices, so this list is the one Settings and the stream bar show.
use gstreamer::{self as gst, prelude::*};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;

/// Samples a second, one channel, as the sound service hands them over.
pub const RATE: u32 = 48_000;

pub struct Source {
    pub name: String,
    pub device: gst::Device,
    /// Whether the system uses this one by itself; None when the sound service doesn't say.
    default: Option<bool>,
}

/// The input to use when none is chosen. None: whatever the sound service picks.
pub fn default(sources: &[Source]) -> Option<&Source> {
    // The sound service says which one, but the one it uses is not in the list (Secpar's own
    // microphone, a speaker's monitor): then the first that is.
    sources.iter().find(|s| s.default == Some(true)).or_else(|| sources.first().filter(|s| s.default.is_some()))
}

/// The sound service's inputs by name, in its own order. A speaker's monitor (what it plays) and
/// Secpar's own virtual microphone are left out; names that repeat get a number.
pub fn sources() -> Vec<Source> {
    if gst::init().is_err() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Audio/Source"), None);
    if monitor.start().is_err() {
        return Vec::new();
    }
    let devices = monitor.devices();
    monitor.stop();
    let mut out: Vec<Source> = Vec::new();
    for device in devices {
        let props = device.properties();
        let prop = |key: &str| props.as_ref().and_then(|p| p.get::<String>(key).ok()).unwrap_or_default();
        if prop("device.class") == "monitor" || prop("media.class").contains("Sink") {
            continue;
        }
        let name = device.display_name().trim().to_string();
        if name.is_empty() || name.contains("Secpar Microphone") {
            continue;
        }
        let mut label = name.clone();
        let mut n = 1;
        while out.iter().any(|s| s.name == label) {
            n += 1;
            label = format!("{name} {n}");
        }
        let default = props.as_ref().and_then(|p| p.get::<bool>("is-default").ok());
        out.push(Source { name: label, device, default });
    }
    out
}

/// One running input. Dropping it stops the input.
pub struct Input {
    pipeline: gst::Pipeline,
    source: gst::Element,
}

impl Input {
    /// Starts `device` (None: the sound service's own choice), handing one-channel samples at [RATE] to `feed`; `failed` turns on when
    /// the input stops by itself (unplugged, the sound service went away).
    pub fn start(device: Option<&gst::Device>, feed: SyncSender<Vec<f32>>, failed: Arc<AtomicBool>) -> Result<Input, String> {
        let source = match device {
            Some(device) => device.create_element(None).ok(),
            None => gst::ElementFactory::make("autoaudiosrc").build().ok(),
        }
        .ok_or("The microphone could not be opened")?;
        // PipeWire ends the stream when its microphone goes away, instead of moving it to another.
        if device.is_some() && source.has_property("stream-properties") {
            source.set_property("stream-properties", gst::Structure::builder("props").field("node.dont-reconnect", "true").build());
        }
        let pipeline = gst::Pipeline::new();
        // Asked for all the channels PipeWire says there are, or two come and the voice from one of many
        // is mixed down to a quiet one.
        let channels = device.and_then(|d| d.properties()?.get::<String>("audio.channels").ok()?.parse::<u32>().ok()).filter(|n| (3..=64).contains(n));
        let channels = channels.map_or(String::new(), |n| format!("audio/x-raw,channels={n} ! "));
        let rest = gst::parse::bin_from_description(
            &format!("{channels}audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved,rate={RATE} ! appsink name=sink max-buffers=8 drop=true sync=false"),
            true,
        )
        .map_err(|_| "The microphone could not be opened (GStreamer's audio plugins are missing)".to_string())?;
        pipeline.add_many([&source, rest.upcast_ref()]).map_err(|_| "The microphone could not be opened".to_string())?;
        source.link(&rest).map_err(|_| "The microphone could not be opened".to_string())?;
        let sink = rest
            .by_name("sink")
            .and_then(|e| e.downcast::<gstreamer_app::AppSink>().ok())
            .ok_or("The microphone could not be opened")?;
        {
            let failed = failed.clone();
            let mut mixer = super::Mixer::default();
            sink.set_callbacks(
                gstreamer_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        if let Some(buffer) = sample.buffer() {
                            if let Ok(map) = buffer.map_readable() {
                                let channels = sample.caps().and_then(|c| c.structure(0)?.get::<i32>("channels").ok()).unwrap_or(1).max(1);
                                let samples: Vec<f32> = map.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
let _ = feed.try_send(mixer.mix(&samples, channels as usize, RATE, |s| s));
                            }
                        }
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .eos(move |_| failed.store(true, Ordering::Relaxed))
                    .build(),
            );
        }
        let input = Input { pipeline, source };
        if let Some(bus) = input.pipeline.bus() {
            // No main loop runs here: errors are caught as they are posted, the rest let go.
            bus.set_sync_handler(move |_, message| {
                if matches!(message.view(), gst::MessageView::Error(_)) {
                    failed.store(true, Ordering::Relaxed);
                }
                gst::BusSyncReply::Drop
            });
        }
        input.pipeline.set_state(gst::State::Playing).map_err(|_| "The microphone could not start".to_string())?;
        Ok(input)
    }

    /// Whether the sound service has put another microphone in the place of the one asked for.
    pub fn moved(&self) -> bool {
        if !self.source.has_property("current-device") {
            return false;
        }
        let name = |key: &str| self.source.property::<Option<String>>(key).unwrap_or_default();
        let (now, wanted) = (name("current-device"), name("device"));
        !now.is_empty() && !wanted.is_empty() && now != wanted
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
