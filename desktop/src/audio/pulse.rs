//! Linux desktop sound-service fallback when ALSA's default PCM cannot open.
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::{AppSrc, AppSrcCallbacks};
use std::sync::{Arc, Mutex};

/// Samples per channel handed over at a time (5 ms).
const CHUNK: usize = 240;

pub struct Output {
    pipeline: gst::Pipeline,
}
impl Output {
    pub fn open(queue: Arc<Mutex<super::Buffer>>) -> Result<Self, String> {
        gst::init().map_err(|e| format!("Could not initialize desktop audio: {e}"))?;
        // The sound service asks for the next few milliseconds when it has room, as the other
        // outputs do, so the one queue in front of it is all there is to catch up on.
        let pipeline = gst::parse::launch(concat!(
            "appsrc name=input is-live=true format=time do-timestamp=true block=false ",
            "max-buffers=1 max-bytes=0 max-time=0 ",
            "caps=audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2 ",
            "! audioconvert ! audioresample ! pulsesink sync=false ",
            "buffer-time=40000 latency-time=10000 client-name=Secpar"
        ))
        .map_err(|e| format!("Could not open desktop sound service: {e}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "Invalid audio pipeline")?;
        let input = pipeline
            .by_name("input")
            .ok_or("Missing audio input")?
            .downcast::<AppSrc>()
            .map_err(|_| "Invalid audio input")?;
        input.set_callbacks(AppSrcCallbacks::builder().need_data(move |input, _| {
            let mut bytes = Vec::with_capacity(CHUNK * 8);
            {
                let mut queue = queue.lock().unwrap();
                for _ in 0..CHUNK {
                    for sample in queue.frame(48_000) { bytes.extend_from_slice(&sample.to_le_bytes()); }
                }
            }
            let mut buffer = gst::Buffer::from_mut_slice(bytes);
            buffer.get_mut().unwrap().set_duration(gst::ClockTime::from_mseconds(5));
            let _ = input.push_buffer(buffer); // refused only while closing
        }).build());
        let output = Self {
            pipeline,
        };
        // Opening the sink happens in NULL -> READY, before waiting for PCM.
        // Detect an unavailable desktop service here so ALSA can be tried.
        output
            .pipeline
            .set_state(gst::State::Ready)
            .map_err(|e| format!("Could not connect to desktop sound service: {e}"))?;
        output
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("Could not start desktop sound service: {e}"))?;
        Ok(output)
    }
    pub fn failed(&self) -> bool {
        self.pipeline.bus().is_some_and(|bus| bus.pop_filtered(&[gst::MessageType::Error]).is_some())
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
