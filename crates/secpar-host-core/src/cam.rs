//! A client's camera arriving at the host (CAM packets, docs/stream-protocol.md, Camera): frames
//! put back together from their pieces, in the order they need each other ([Assembler]), and turned
//! into pictures ([Worker]) for the camera of its own that every host shows them as.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Plaintext bytes in one CAM packet, the same as a video shard.
pub const CHUNK: usize = 1152;
/// The picture size clients send and the virtual cameras offer, unless `dev.start` asks for 1080.
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;

/// The size for the height in a `dev.start`.
pub fn size(height: Option<u32>) -> (u32, u32) {
    if height == Some(1080) { (1920, 1080) } else { (WIDTH, HEIGHT) }
}
/// A frame of more pieces than this is refused (about 2.3 MB).
pub const MOST_CHUNKS: u16 = 2048;
/// A frame not complete this long after its first piece is given up.
const GIVE_UP: Duration = Duration::from_millis(250);
/// A frame number this far behind the newest shown, or behind it this long after, is a client that
/// started counting again (another camera, a new connection), not a late frame.
const RESTART: u32 = 60;
const RESTART_AFTER: Duration = Duration::from_millis(500);

struct Partial {
    count: u16,
    pieces: BTreeMap<u16, Vec<u8>>,
    first: Instant,
}

/// An H.264 frame that came before the one it needs waits this long for it.
const HELD: Duration = Duration::from_millis(80);
/// A full picture is asked for again when none came after this.
const ASK_AGAIN: Duration = Duration::from_millis(500);

/// Puts camera frames back together, from their spare packets too when the client sends some. Frames
/// that lose more are dropped: the next one follows in 33 ms, and a camera picture repeated or
/// skipped once is not noticed. An H.264 frame needs the one before it, so after a lost one nothing is
/// handed out until the client sends a full picture ([Assembler::ask]).
#[derive(Default)]
pub struct Assembler {
    partial: BTreeMap<u32, Partial>,
    /// The newest frame handed out: older ones that complete later are stale.
    last: Option<(u32, Instant)>,
    pub dropped: u64,
    /// Frames that only their spare packets saved.
    pub saved: u64,
    /// H.264 frames that came before the one they need.
    held: BTreeMap<u32, (Vec<u8>, Instant)>,
    /// A frame was lost that the next ones need.
    broken: bool,
    asked: Option<Instant>,
}

impl Assembler {
    /// The decoder could not use a frame: the next ones need a full picture first.
    pub fn broken(&mut self) {
        self.broken = true;
        self.held.clear();
    }

    /// Whether to ask the client for a full picture (`dev.key`) now.
    pub fn ask(&mut self) -> bool {
        let now = Instant::now();
        if !self.broken || self.asked.is_some_and(|t| now.duration_since(t) < ASK_AGAIN) {
            return false;
        }
        self.asked = Some(now);
        true
    }

    /// One CAM packet: frame number, piece index (spare packets go on from the count), piece count,
    /// plaintext. Whole frames (JPEG or H.264, without their `captureUs`) come back in order once the
    /// last piece arrives.
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, data: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if let Some(whole) = self.whole(frame, frag, count, data) {
            self.in_order(frame, whole, &mut out);
        }
        // The one they wait for is not coming.
        if self.held.values().next().is_some_and(|(_, since)| since.elapsed() > HELD) {
            self.broken();
        }
        out
    }

    fn in_order(&mut self, frame: u32, whole: Vec<u8>, out: &mut Vec<Vec<u8>>) {
        let needs = secpar_stream::camera::is_video(&whole) && !secpar_stream::camera::is_full(&whole);
        if needs && self.broken {
            self.shown(frame);
            return;
        }
        if needs && !self.last.is_some_and(|(last, _)| last.wrapping_add(1) == frame) {
            if self.last.is_none() {
                self.broken();
                self.shown(frame);
            } else {
                self.held.insert(frame, (whole, Instant::now()));
            }
            return;
        }
        if !needs {
            self.broken = false;
            self.asked = None;
        }
        out.push(whole);
        self.shown(frame);
        while let Some((whole, _)) = self.held.remove(&frame.wrapping_add(out.len() as u32)) {
            out.push(whole);
            self.shown(frame.wrapping_add(out.len() as u32 - 1));
        }
    }

    /// Frames before this one are too late now.
    fn shown(&mut self, frame: u32) {
        let before = self.partial.len();
        self.partial.retain(|n, _| *n > frame);
        self.dropped += (before - self.partial.len()) as u64;
        self.held.retain(|n, _| *n > frame);
        self.last = Some((frame, Instant::now()));
    }

    fn whole(&mut self, frame: u32, frag: u16, count: u16, data: &[u8]) -> Option<Vec<u8>> {
        if count == 0 || count > MOST_CHUNKS || frag >= count.saturating_mul(2) || data.is_empty() {
            return None;
        }
        // Spare packets are numbered on from the last piece.
        if data.len() > if frag < count { CHUNK } else { CHUNK + 3 } {
            return None;
        }
        let now = Instant::now();
        if let Some((last, at)) = self.last.filter(|(last, _)| frame <= *last) {
            if last - frame < RESTART && now.duration_since(at) < RESTART_AFTER {
                return None;
            }
            self.last = None;
            self.partial.clear();
            self.held.clear();
        }
        let before = self.partial.len();
        self.partial.retain(|_, p| now.duration_since(p.first) < GIVE_UP);
        self.dropped += (before - self.partial.len()) as u64;
        let p = self.partial.entry(frame).or_insert_with(|| Partial { count, pieces: BTreeMap::new(), first: now });
        if p.count != count {
            return None;
        }
        p.pieces.insert(frag, data.to_vec());
        let all = p.pieces.range(..count).count() == count as usize;
        let restored = if all { None } else { secpar_stream::camera::restore(count, &p.pieces) };
        if !all && restored.is_none() {
            if self.partial.len() > 4 {
                // Pieces of many frames at once: the oldest will not make it.
                let oldest = *self.partial.keys().next().unwrap();
                self.partial.remove(&oldest);
                self.dropped += 1;
            }
            return None;
        }
        let p = self.partial.remove(&frame)?;
        self.saved += restored.is_some() as u64;
        let whole = restored.unwrap_or_else(|| p.pieces.into_values().take(count as usize).flatten().collect());
        let picture = whole.get(8..)?;
        // Anything else is not shown.
        let known = picture.len() > 4 && picture[..2] == [0xFF, 0xD8] || secpar_stream::camera::is_video(picture);
        known.then(|| picture.to_vec())
    }
}

/// One picture for the virtual camera.
pub enum Picture {
    Jpeg(Vec<u8>),
    /// Decoded from H.264.
    Planes(secpar_cam264::Planes),
}

/// Turns whole frames into pictures on a thread of its own: H.264 is decoded here, JPEG passes.
struct Worker {
    frames: Option<mpsc::SyncSender<Vec<u8>>>,
    waiting: Arc<AtomicUsize>,
    /// A frame could not be decoded.
    failed: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    fn start(mut show: impl FnMut(Picture) + Send + 'static) -> Result<Worker, String> {
        let (frames, rx) = mpsc::sync_channel::<Vec<u8>>(16);
        let (waiting, failed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let (left, bad) = (waiting.clone(), failed.clone());
        let work = move || {
            let mut decoder = None;
            for data in rx {
                let behind = left.fetch_sub(1, Ordering::Relaxed) > 1;
                let picture = if secpar_stream::camera::is_video(&data) {
                    let decoded = match &mut decoder {
                        Some(d) => secpar_cam264::Decoder::decode(d, &data),
                        None => secpar_cam264::Decoder::new().and_then(|d| decoder.insert(d).decode(&data)),
                    };
                    match decoded {
                        Ok(planes) => Picture::Planes(planes),
                        Err(_) => {
                            decoder = None;
                            bad.store(true, Ordering::Relaxed);
                            continue;
                        }
                    }
                } else {
                    Picture::Jpeg(data)
                };
                // Behind: every frame is decoded, only the newest is shown.
                if !behind {
                    show(picture);
                }
            }
        };
        let thread = std::thread::Builder::new().name("secpar-cam".into()).spawn(work).map_err(|_| "Could not start the camera thread")?;
        Ok(Worker { frames: Some(frames), waiting, failed, thread: Some(thread) })
    }

    /// False: no room, the frame is lost.
    fn send(&self, frame: Vec<u8>) -> bool {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let sent = self.frames.as_ref().is_some_and(|f| f.try_send(frame).is_ok());
        if !sent {
            self.waiting.fetch_sub(1, Ordering::Relaxed);
        }
        sent
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.frames = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// CAM packets in, pictures out to `show`, which runs on a thread of its own. Dropping it ends that.
pub struct Input {
    pub frames: Assembler,
    worker: Worker,
}

impl Input {
    pub fn start(show: impl FnMut(Picture) + Send + 'static) -> Result<Input, String> {
        Ok(Input { frames: Assembler::default(), worker: Worker::start(show)? })
    }

    /// One CAM packet: the header's frame number, piece and piece count, and its plaintext. True: ask
    /// the client for a full picture (`dev.key`).
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, payload: &[u8]) -> bool {
        if self.worker.failed.swap(false, Ordering::Relaxed) {
            self.frames.broken();
        }
        for whole in self.frames.push(frame, frag, count, payload) {
            let video = secpar_stream::camera::is_video(&whole);
            if !self.worker.send(whole) && video {
                self.frames.broken();
            }
        }
        self.frames.ask()
    }
}

/// Splits one frame (`captureUs` ‖ JPEG) into CAM packet plaintexts, for clients and tests.
pub fn split(capture_us: u64, jpeg: &[u8]) -> Vec<Vec<u8>> {
    let mut whole = capture_us.to_be_bytes().to_vec();
    whole.extend_from_slice(jpeg);
    whole.chunks(CHUNK).map(<[u8]>::to_vec).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(n: usize) -> Vec<u8> {
        let mut j = vec![0x55; n];
        j[0] = 0xFF;
        j[1] = 0xD8;
        j
    }

    #[test]
    fn a_frame_comes_back_whatever_order_its_pieces_arrive_in() {
        let frame = jpeg(5000);
        let mut pieces = split(7, &frame);
        pieces.reverse();
        let count = pieces.len() as u16;
        let mut a = Assembler::default();
        let mut out = vec![];
        for (i, p) in pieces.iter().enumerate() {
            out = a.push(1, count - 1 - i as u16, count, p);
        }
        assert_eq!(out, [frame]);
    }

    #[test]
    fn a_frame_missing_a_piece_is_dropped_and_a_late_one_is_ignored() {
        let mut a = Assembler::default();
        let one = split(1, &jpeg(3000));
        let two = split(2, &jpeg(3000));
        let n = one.len() as u16;
        assert!(a.push(1, 0, n, &one[0]).is_empty());
        let mut got = vec![];
        for (i, p) in two.iter().enumerate() {
            got = a.push(2, i as u16, n, p);
        }
        assert_eq!(got.len(), 1);
        for (i, p) in one.iter().enumerate().skip(1) {
            assert!(a.push(1, i as u16, n, p).is_empty(), "frame 1 is older than what was shown");
        }
    }

    #[test]
    fn spare_packets_stand_in_for_lost_pieces() {
        let frame = jpeg(58_000);
        let mut whole = 7u64.to_be_bytes().to_vec();
        whole.extend_from_slice(&frame);
        let mut packets = split(7, &frame);
        let count = packets.len() as u16;
        packets.extend(secpar_stream::camera::spares(&whole, 10));
        let mut a = Assembler::default();
        let mut shown = 0;
        for n in 0..20u32 {
            for (i, p) in packets.iter().enumerate() {
                // Four pieces of every picture are lost, others each time.
                if (0..4).any(|l| (n as usize * 7 + l * 11) % count as usize == i) {
                    continue;
                }
                for got in a.push(n, i as u16, count, p) {
                    assert_eq!(got, frame);
                    shown += 1;
                }
            }
        }
        assert_eq!((shown, a.saved), (20, 20));
    }

    #[test]
    fn a_client_that_counts_from_zero_again_is_shown_at_once() {
        let mut a = Assembler::default();
        let one = split(1, &jpeg(900));
        assert!(!a.push(9000, 0, 1, &one[0]).is_empty());
        assert!(a.push(8999, 0, 1, &one[0]).is_empty(), "late");
        assert!(!a.push(0, 0, 1, &one[0]).is_empty(), "another camera took over");
        assert!(!a.push(1, 0, 1, &one[0]).is_empty());
        // Too few frames shown to tell by the number: the time tells.
        assert!(a.push(0, 0, 1, &one[0]).is_empty());
        a.last = a.last.map(|(n, t)| (n, t - RESTART_AFTER));
        assert!(!a.push(0, 0, 1, &one[0]).is_empty());
    }

    #[test]
    fn nonsense_is_refused() {
        let mut a = Assembler::default();
        assert!(a.push(1, 3, 3, &[1]).is_empty());
        assert!(a.push(1, 3, 3, &[60; CHUNK + 3]).is_empty());
        assert!(a.push(1, 6, 3, &[10; CHUNK + 3]).is_empty());
        assert!(a.push(1, 0, 0, &[1]).is_empty());
        assert!(a.push(1, 0, 1, &[0u8; 20]).is_empty(), "not a JPEG");
    }

    fn video(n: u8, full: bool) -> Vec<u8> {
        [&[0, 0, 0, 1, if full { 0x67 } else { 0x41 }][..], &[n; 40]].concat()
    }

    /// Frame `n` in one packet.
    fn one(n: u8, full: bool) -> Vec<u8> {
        split(n as u64, &video(n, full)).remove(0)
    }

    #[test]
    fn video_frames_come_in_order_and_a_lost_one_asks_for_a_full_picture() {
        let mut a = Assembler::default();
        assert!(a.push(0, 0, 1, &one(0, false)).is_empty(), "nothing to go on from");
        assert!(a.ask() && !a.ask(), "asked once");
        assert_eq!(a.push(1, 0, 1, &one(1, true)), [video(1, true)]);
        assert!(!a.ask());
        assert_eq!(a.push(2, 0, 1, &one(2, false)), [video(2, false)]);
        // Two change places on the way.
        assert!(a.push(4, 0, 1, &one(4, false)).is_empty());
        assert!(a.push(5, 0, 1, &one(5, false)).is_empty());
        assert_eq!(a.push(3, 0, 1, &one(3, false)), [video(3, false), video(4, false), video(5, false)]);
        assert!(!a.ask());
        // 6 never comes.
        assert!(a.push(7, 0, 1, &one(7, false)).is_empty());
        assert!(!a.ask(), "it may still come");
        std::thread::sleep(HELD + Duration::from_millis(20));
        assert!(a.push(8, 0, 1, &one(8, false)).is_empty());
        assert!(a.ask());
        assert!(a.push(9, 0, 1, &one(9, false)).is_empty());
        assert_eq!(a.push(10, 0, 1, &one(10, true)), [video(10, true)]);
        assert_eq!(a.push(11, 0, 1, &one(11, false)), [video(11, false)]);
        // JPEG after it, when the client goes back to that, and video again.
        let picture = jpeg(500);
        assert_eq!(a.push(13, 0, 1, &split(0, &picture)[0]), [picture]);
        assert!(a.push(14, 0, 1, &one(14, false)).len() == 1);
    }

    #[test]
    fn video_is_shown_decoded_and_a_bad_frame_asks_for_a_full_one() {
        let planes = secpar_cam264::Planes::from_rgb(&[200; 640 * 360 * 3], 640, 360).unwrap();
        let mut encoder = secpar_cam264::Encoder::new(640, 360, 30, 1000).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut input = Input::start(move |p| drop(tx.send(p))).unwrap();
        let mut push = |n: u32, data: &[u8]| {
            let pieces = split(0, data);
            let count = pieces.len() as u16;
            pieces.iter().enumerate().fold(false, |ask, (i, p)| input.push(n, i as u16, count, p) || ask)
        };
        let mut next = |rx: &mpsc::Receiver<Picture>| rx.recv_timeout(Duration::from_secs(2));
        assert!(!push(0, &encoder.encode(&planes).unwrap().unwrap()));
        assert!(matches!(next(&rx), Ok(Picture::Planes(p)) if (p.w, p.h) == (640, 360) && p.data[0].abs_diff(200) < 4));
        assert!(!push(1, &jpeg(900)));
        assert!(matches!(next(&rx), Ok(Picture::Jpeg(_))));
        push(2, &video(1, false));
        std::thread::sleep(Duration::from_millis(200));
        assert!(push(3, &video(2, false)), "the decoder gave up");
        encoder.full_picture();
        assert!(!push(4, &encoder.encode(&planes).unwrap().unwrap()));
        assert!(matches!(next(&rx), Ok(Picture::Planes(_))));
    }
}
