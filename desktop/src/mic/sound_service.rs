//! Linux: microphones as PipeWire or PulseAudio lists them, through GStreamer (already the Linux
//! client's media stack). Virtual sources made there (noise suppression, OBS, loopbacks) never
//! show up as ALSA devices, so this list is the one Settings and the stream bar show.
use gstreamer::{self as gst, prelude::*};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;

/// Samples a second, one channel, as the sound service hands them over.
pub const RATE: u32 = 48_000;

/// The sound service's inputs by name, in its own order. A speaker's monitor (what it plays) and
/// Secpar's own virtual microphone are left out; names that repeat get a number.
pub fn sources() -> Vec<(String, gst::Device)> {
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
    let mut out: Vec<(String, gst::Device)> = Vec::new();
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
        while out.iter().any(|(l, _)| *l == label) {
            n += 1;
            label = format!("{name} {n}");
        }
        out.push((label, device));
    }
    out
}

/// One running input. Dropping it stops the input.
pub struct Input(gst::Pipeline);

impl Input {
    /// Starts `device`, handing one-channel samples at [RATE] to `feed`; `failed` turns on when
    /// the input stops by itself (unplugged, the sound service went away).
    pub fn start(device: &gst::Device, feed: SyncSender<Vec<f32>>, failed: Arc<AtomicBool>) -> Result<Input, String> {
        let source = device.create_element(None).map_err(|_| "The microphone could not be opened".to_string())?;
        let pipeline = gst::Pipeline::new();
        let rest = gst::parse::bin_from_description(
            &format!("audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved,channels=1,rate={RATE} ! appsink name=sink max-buffers=8 drop=true sync=false"),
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
            sink.set_callbacks(
                gstreamer_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        if let Some(buffer) = sample.buffer() {
                            if let Ok(map) = buffer.map_readable() {
                                let samples = map.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                                let _ = feed.try_send(samples);
                            }
                        }
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .eos(move |_| failed.store(true, Ordering::Relaxed))
                    .build(),
            );
        }
        let input = Input(pipeline);
        input.0.set_state(gst::State::Playing).map_err(|_| "The microphone could not start".to_string())?;
        if let Some(bus) = input.0.bus() {
            // No main loop runs here: errors are caught as they are posted, the rest let go.
            bus.set_sync_handler(move |_, message| {
                if matches!(message.view(), gst::MessageView::Error(_)) {
                    failed.store(true, Ordering::Relaxed);
                }
                gst::BusSyncReply::Drop
            });
        }
        Ok(input)
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}
