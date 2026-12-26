use super::*;

#[test]
fn idle_frames_are_capped_independently_of_stream_rate() {
    for fps in [30, 60, 120] {
        let interval = stream_interval(fps, None);
        let mut sent = Duration::ZERO;
        let mut count = 0;
        for slot in 1..=fps * 3 {
            let now = interval * slot;
            if idle_repeat_due(now - sent, false) {
                sent = now;
                count += 1;
            }
        }
        assert!((5..=6).contains(&count), "{fps} fps stream sent {count} repeats in 3 s");
    }
    assert!(!idle_repeat_due(Duration::from_millis(499), false));
    assert!(idle_repeat_due(Duration::from_millis(500), false));
    assert!(idle_repeat_due(Duration::ZERO, true));
}

#[test]
fn packet_schedule_finishes_systematic_data_at_the_same_offset_for_every_size() {
    for size in [1, 1200, 4800, 8400, 9600, 20_000, 80_000, 160_000, 400_000] {
        for (fec, spread) in [5, 20, 50].into_iter().flat_map(|f| [1u8, 2, 3].map(|s| (f, s))) {
            let data:Vec<u8>=(0..size).map(|i|(i%251) as u8).collect();
            let fh=FrameHeader{refresh: false, back: 0, len:size as u32,capture_us:0,keyframe:true,codec:Codec::H264};
            let packets=packetize(0,&fh,&data,fec);
            let (width,lead)=video_packet_schedule(&packets,spread);let lead=lead.as_millis() as u64;
            let mut shards=vec![None;packets.len()];
            let mut completed=None;
            for (batch,chunk) in packets.chunks(width).enumerate() {
                for (h,payload) in chunk {shards[h.frag as usize]=Some(payload.clone());}
                if let Some(frame)=assemble(packets[0].0.k as usize,fec,shards.clone()) {
                    completed=Some((batch as u64,frame));break;
                }
            }
            let (at,(header,payload))=completed.expect("a lossless frame must assemble");
            assert_eq!(at,lead,"size={size} fec={fec} spread={spread}");assert!(lead<=spread as u64);
            assert_eq!(header,fh);assert_eq!(payload,data);
            let batches=packets.len().div_ceil(width);
            assert!(batches<=spread as usize+1);
        }
    }
}
use crate::prs::frame::assemble;
use std::collections::BTreeMap;
use std::sync::mpsc;

#[test]
fn host_quality_ceiling_limits_native_and_requested_sizes_without_upscaling() {
    assert_eq!(quality_limit("smooth",0,0,120),(1920,1080,120));
    assert_eq!(quality_limit("battery",3840,2160,60),(1280,720,60));
    assert_eq!(quality_limit("sharp",1280,720,30),(1280,720,30));
    assert_eq!(quality_limit("2160p60",7680,4320,120),(3840,2160,120));
    assert_eq!(quality_limit("auto",0,0,120),(0,0,120));
}

const KEY: [u8; 32] = [7; 32];

/// Exercises actual concurrent capture/encoding, rather than only the slot counter.
#[test]
#[ignore = "Requires an unlocked Windows desktop and hardware encoders; run explicitly"]
fn concurrent_hardware_streams_deliver_independent_video() {
    fn start(codecs: Vec<String>) -> (StreamSession, Arc<AtomicBool>, std::thread::JoinHandle<u32>) {
        let params=Params{w:640,h:360,fps:30,codecs,max_kbps:3000,audio:false,cands:vec![],public:None,display:String::new(),gate:None,encoder:Default::default(),rect:Default::default(),chroma444:false,mic:Default::default(),cam:Default::default(),device:String::new(), late_cands: false, smooth: false};
        let (ready,session)=StreamSession::start(params,IpAddr::from([127,0,0,1]),Arc::new(|_|{}),Box::new(|_|{})).expect("Concurrent hardware stream must start");
        let ServerMsg::StreamReady{port,session:sid,key,codec,..}=ready else {panic!("Missing stream readiness")};
        eprintln!("Concurrent hardware stream opened: {codec}");
        let key:[u8;32]=STANDARD.decode(key).unwrap().try_into().unwrap();
        let mut peer=Phone::new(&key,sid); peer.sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let stop=Arc::new(AtomicBool::new(false)); let done=stop.clone();
        let worker=std::thread::spawn(move || {
            let address=SocketAddr::from(([127,0,0,1],port)); let mut packets=0; let mut probe=Instant::now()-Duration::from_secs(1);
            while !done.load(Ordering::Relaxed) {
                if probe.elapsed()>Duration::from_millis(200) {peer.probe(address,1);probe=Instant::now();}
                if let Some((header,_))=peer.recv() {if header.typ==Type::Video {packets+=1;}}
            }
            packets
        });
        (session,stop,worker)
    }
    let (first,stop_first,read_first)=start(vec!["av1".into(),"hevc".into(),"h264".into()]);
    let (second,stop_second,read_second)=start(vec!["h264".into()]);
    let (third,stop_third,read_third)=start(vec!["h264".into()]);
    assert_eq!(SharedCapture::active_source_count(),1,"All viewers share one monitor capture");
    let overflow=Params{w:640,h:360,fps:30,codecs:vec!["h264".into()],max_kbps:3000,audio:false,cands:vec![],public:None,display:String::new(),gate:None,encoder:Default::default(),rect:Default::default(),chroma444:false,mic:Default::default(),cam:Default::default(),device:String::new(), late_cands: false, smooth: false};
    assert!(matches!(StreamSession::start(overflow,IpAddr::from([127,0,0,1]),Arc::new(|_|{}),Box::new(|_|{})),Err(ServerMsg::StreamError{code,..}) if code=="connection_limit"));
    std::thread::sleep(Duration::from_secs(1));
    stop_first.store(true,Ordering::Relaxed); let first_packets=read_first.join().unwrap(); drop(first);
    let (replacement,stop_replacement,read_replacement)=start(vec!["h264".into()]);
    std::thread::sleep(Duration::from_millis(300));
    stop_second.store(true,Ordering::Relaxed); let second_packets=read_second.join().unwrap(); drop(second);
    stop_third.store(true,Ordering::Relaxed); let third_packets=read_third.join().unwrap(); drop(third);
    stop_replacement.store(true,Ordering::Relaxed); let replacement_packets=read_replacement.join().unwrap(); drop(replacement);
    assert!(first_packets>0,"First session received no video");
    assert!(second_packets>0,"Second session received no video");
    assert!(third_packets>0,"Third session received no video");
    assert!(replacement_packets>0,"Replacement session received no video");
    // The last pipeline closes on its own thread just after its last viewer leaves.
    let closing=Instant::now();
    while SharedCapture::active_source_count()>0 && closing.elapsed()<Duration::from_secs(2) {std::thread::sleep(Duration::from_millis(10));}
    assert_eq!(SharedCapture::active_source_count(),0,"Capture stops after the last viewer leaves");
    eprintln!("Independent video packets received: {first_packets}, {second_packets}, {third_packets}; replacement {replacement_packets}");
}

struct Phone {
    sock: UdpSocket,
    crypt: Crypt,
    seq: u32,
}

impl Phone {
    fn new(key: &[u8; 32], session: u32) -> Phone {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        Phone { sock, crypt: Crypt::new(key, session), seq: 0 }
    }

    fn send(&mut self, to: SocketAddr, typ: Type, plain: &[u8]) {
        let h = Header { seq: self.seq, ..hdr(typ, 0) };
        self.seq += 1;
        self.sock.send_to(&self.crypt.seal(Dir::PhoneToHost, &h, plain), to).unwrap();
    }

    fn probe(&mut self, to: SocketAddr, t: u64) {
        let mut p = [0u8; 16];
        p[..8].copy_from_slice(&t.to_be_bytes());
        self.send(to, Type::Probe, &p);
    }

    fn recv(&self) -> Option<(Header, Vec<u8>)> {
        let mut b = [0u8; 2048];
        let (n, _) = self.sock.recv_from(&mut b).ok()?;
        self.crypt.open(Dir::HostToPhone, &b[..n])
    }
}

type Sink = mpsc::Receiver<ClientMsg>;

/// A host-side control loop on 127.0.0.1 with no media threads.
fn host(timeout: Duration) -> (Arc<Shared>, SocketAddr, Sink, std::thread::JoinHandle<()>) {
    host_with(timeout, |_| {})
}

fn host_with(timeout: Duration, setup: impl FnOnce(&mut Shared)) -> (Arc<Shared>, SocketAddr, Sink, std::thread::JoinHandle<()>) {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    let mut sh = Shared::new(sock, &KEY, 42, Target { kbps: 10000, fec: 15, notch: 0 });
    setup(&mut sh);
    let sh = Arc::new(sh);
    let (tx, rx) = mpsc::channel();
    let s = sh.clone();
    let t = std::thread::spawn(move || {
        let mut br = Bitrate::new(10000, 3);
        control(&s, &mut |m| tx.send(m).unwrap(), &mut br, timeout)
    });
    (sh, addr, rx, t)
}

fn stop(sh: &Shared, t: std::thread::JoinHandle<()>) {
    sh.stop.store(true, Ordering::SeqCst);
    t.join().unwrap();
}

#[test]
fn follows_new_probe_address() {
    let (sh, host_addr, _, t) = host(TIMEOUT);
    let (mut a, mut b) = (Phone::new(&KEY, 42), Phone::new(&KEY, 42));
    a.probe(host_addr, 1234);
    let (h, p) = a.recv().expect("PROBE answered");
    assert_eq!(h.typ, Type::Probe);
    assert_eq!(&p[8..16], &1234u64.to_be_bytes(), "echoes the phone's t");
    assert_eq!(sh.peer(), Some(a.sock.local_addr().unwrap()));
    assert!(sh.idr.swap(false, Ordering::SeqCst), "first PROBE asks for a keyframe");

    // the phone moved networks: same session, new address
    b.seq = a.seq;
    b.probe(host_addr, 99);
    assert!(b.recv().is_some());
    assert_eq!(sh.peer(), Some(b.sock.local_addr().unwrap()));
    assert!(sh.send(hdr(Type::Cursor, 0), &[0; 5]));
    assert_eq!(b.recv().map(|(h, _)| h.typ), Some(Type::Cursor), "media follows the new address");
    assert!(a.recv().is_none(), "old address gets nothing");
    stop(&sh, t);
}

#[test]
fn ignores_unauthenticated_probe() {
    let (sh, host_addr, _, t) = host(TIMEOUT);
    let mut bad = Phone::new(&[9; 32], 42);
    bad.probe(host_addr, 1);
    assert!(bad.recv().is_none());
    assert_eq!(sh.peer(), None);

    // a replayed (old seq) PROBE from another address can't hijack the stream
    let mut a = Phone::new(&KEY, 42);
    a.seq = 10;
    a.probe(host_addr, 1);
    assert!(a.recv().is_some());
    let mut replay = Phone::new(&KEY, 42);
    replay.seq = 10;
    replay.probe(host_addr, 1);
    assert!(replay.recv().is_none());
    assert_eq!(sh.peer(), Some(a.sock.local_addr().unwrap()));
    stop(&sh, t);
}

#[test]
fn dedup_by_event_id() {
    let (sh, host_addr, rx, t) = host(TIMEOUT);
    let mut p = Phone::new(&KEY, 42);
    let ev = |i: u32| format!(r#"{{"i":{i},"t":"mouse.move","dx":{i},"dy":0}}"#);
    // each event goes out three times (newest plus the previous two), one packet lost, one reordered
    let packets = [vec![1], vec![2, 1], vec![4, 3, 2], vec![3, 2, 1], vec![5, 4, 3]];
    for ids in packets {
        let body = format!("[{}]", ids.iter().map(|&i| ev(i)).collect::<Vec<_>>().join(","));
        p.send(host_addr, Type::Input, body.as_bytes());
    }
    let mut got = Vec::new();
    while let Ok(m) = rx.recv_timeout(Duration::from_millis(500)) {
        got.push(m);
    }
    assert_eq!(got, (1..=5).map(|dx| ClientMsg::MouseMove { dx, dy: 0 }).collect::<Vec<_>>());
    stop(&sh, t);
}

#[test]
fn held_keys_are_let_go_once() {
    let mut held = Held::default();
    let key = |vk, down| ClientMsg::Key { vk, down, pos: None };
    for ev in [key(65, true), key(65, true), key(66, true), key(66, false), ClientMsg::MouseButton { b: "left".into(), down: true }] {
        held.see(&ev);
    }
    assert_eq!(held.release(), [key(65, false), ClientMsg::MouseButton { b: "left".into(), down: false }]);
    assert!(held.release().is_empty());
}

#[test]
fn times_out_after_silence() {
    assert_eq!(TIMEOUT, Duration::from_secs(12));
    let (sh, host_addr, _, t) = host(Duration::from_millis(300));
    let mut p = Phone::new(&KEY, 42);
    let start = Instant::now();
    for _ in 0..4 {
        p.probe(host_addr, 1); // activity keeps it alive
        std::thread::sleep(Duration::from_millis(150));
    }
    assert!(!sh.stopped());
    t.join().unwrap();
    assert!(sh.stopped());
    let took = start.elapsed();
    assert!(took >= Duration::from_millis(700) && took < Duration::from_secs(2), "{took:?}");

    // BYE ends it at once
    let (sh, host_addr, _, t) = host(TIMEOUT);
    p.seq = 0;
    p.send(host_addr, Type::Bye, &[]);
    t.join().unwrap();
    assert!(sh.stopped());
}

#[test]
fn report_drives_bitrate_and_idr_is_rate_limited() {
    let (sh, host_addr, _, t) = host(TIMEOUT);
    let mut p = Phone::new(&KEY, 42);
    let mut report = [0u8; 16];
    report[4..6].copy_from_slice(&30u16.to_be_bytes()); // 3% loss
    report[10..12].copy_from_slice(&10u16.to_be_bytes());
    for _ in 0..3 {
        p.send(host_addr, Type::Report, &report);
    }
    p.send(host_addr, Type::Idr, &[]);
    // the receive thread shares the machine with other tests: let every packet land, then wait for the target
    std::thread::sleep(Duration::from_millis(200));
    let end = Instant::now() + Duration::from_secs(2);
    while *sh.target.lock().unwrap() != (Target { kbps: 7500, fec: 25, notch: 0 }) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*sh.target.lock().unwrap(), Target { kbps: 7500, fec: 25, notch: 0 });
    assert!(sh.idr.swap(false, Ordering::SeqCst));
    p.send(host_addr, Type::Idr, &[]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!sh.idr.load(Ordering::SeqCst), "at most one keyframe per 250 ms");
    std::thread::sleep(Duration::from_millis(200));
    p.send(host_addr, Type::Idr, &[]);
    let end = Instant::now() + Duration::from_secs(2);
    while !sh.idr.load(Ordering::SeqCst) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(sh.idr.load(Ordering::SeqCst));
    stop(&sh, t);
}

/// Shards of one frame as they arrive.
struct Partial {
    k: usize,
    p: usize,
    shards: Vec<Option<Vec<u8>>>,
    first_us: u64,
}

/// H6: real capture → hardware encode → PRS on 127.0.0.1 → a receiver built on `prs` that
/// drops 10% of media packets, rebuilds frames through FEC and asks for keyframes like the phone.
#[test]
fn loopback_streams_real_frames() {
    loopback(false);
}

/// The same with 4:4:4 packed: the encoder takes the double-height frame and the stream runs.
#[test]
fn loopback_streams_full_colour_frames() {
    loopback(true);
}

fn loopback(chroma444: bool) {
    let (w, h, max_kbps) = if std::env::var_os("SECPAR_TEST_NATIVE_RESOLUTION").is_some() {
        (0, 0, 40_000)
    } else {
        (1280, 720, 10_000)
    };
    let p = Params { w, h, fps: 60, codecs: vec!["h264".into()], max_kbps, audio: true, cands: vec![], public: None, display: String::new(), gate: None, encoder: Default::default(), rect: Default::default(), chroma444, mic: Default::default(), cam: Default::default(), device: String::new(), late_cands: false, smooth: false };
    let notify: Notify = Arc::new(|_| {});
    let (ready, session) = match StreamSession::start(p, IpAddr::from([127, 0, 0, 1]), notify, Box::new(|_| {})) {
        Ok(r) => r,
        Err(e) => return eprintln!("no stream on this PC: {e:?}"),
    };
    let ServerMsg::StreamReady { codec, w, h, port, session: sid, key, chroma, .. } = ready else { panic!("{ready:?}") };
    assert_eq!((codec.as_str(), w % 2, h % 2), ("h264", 0, 0));
    assert_eq!(chroma.as_deref(), chroma444.then_some("444"), "4:4:4 is what was asked for");
    let key: [u8; 32] = STANDARD.decode(key).unwrap().try_into().unwrap();
    let host_addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut ph = Phone::new(&key, sid);
    ph.sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();

    let mut rng = 0x2545F4914F6CDD1Du64;
    let mut drop10 = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng.is_multiple_of(10)
    };
    let (mut partial, mut done) = (BTreeMap::<u32, Partial>::new(), BTreeMap::<u32, (bool, u64, u64)>::new());
    let (mut got_video, mut last_probe, mut last_report) = (false, Instant::now() - Duration::from_secs(1), Instant::now());
    let (mut media, mut dropped, mut idrs, mut audio) = (0u32, 0u32, 0u32, 0u32);
    let (mut decodable, mut need_key, mut next_id) = (Vec::new(), true, 0u32);
    let start = Instant::now();
    let mut first_frame_at = None;
    let mut last_idr = Instant::now();
    let (mut max_seq, mut received) = (0u32, 0u32);
    while decodable.len() < 120 && start.elapsed() < Duration::from_secs(15) {
        if last_probe.elapsed() >= Duration::from_millis(if got_video { 1000 } else { 200 }) {
            ph.probe(host_addr, now_us());
            last_probe = Instant::now();
        }
        if last_report.elapsed() >= Duration::from_millis(100) {
            let mut r = [0u8; 16];
            r[4..6].copy_from_slice(&((dropped * 1000 / media.max(1)) as u16).to_be_bytes());
            r[10..12].copy_from_slice(&1u16.to_be_bytes());
            ph.send(host_addr, Type::Report, &r);
            (media, dropped, last_report) = (0, 0, Instant::now());
        }
        let Some((hd, plain)) = ph.recv() else { continue };
        (max_seq, received) = (max_seq.max(hd.seq), received + 1);
        match hd.typ {
            Type::Audio => {
                assert!(plain.len() > 8);
                audio += 1;
            }
            Type::Video | Type::Fec => {
                got_video = true;
                media += 1;
                if drop10() {
                    dropped += 1;
                    continue;
                }
                if done.contains_key(&hd.frame_id) {
                    continue;
                }
                let f = partial.entry(hd.frame_id).or_insert_with(|| Partial {
                    k: hd.k as usize,
                    p: hd.flags as usize,
                    shards: vec![None; hd.count as usize],
                    first_us: now_us(),
                });
                f.shards[hd.frag as usize] = Some(plain);
                if f.shards.iter().flatten().count() >= f.k {
                    if let Some((fh, data)) = assemble(f.k, f.p, f.shards.clone()) {
                        assert_eq!(data.len(), fh.len as usize);
                        assert!(data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]), "Annex B");
                        done.insert(hd.frame_id, (fh.keyframe, fh.capture_us, f.first_us));
                        partial.remove(&hd.frame_id);
                    }
                }
            }
            _ => {}
        }
        // In-order delivery like the phone: a frame missing for 50 ms (or overtaken) is dropped,
        // and decoding resumes at the next keyframe, which is requested at most every 250 ms.
        while let Some(&(key, cap, at)) = done.get(&next_id) {
            first_frame_at.get_or_insert_with(Instant::now);
            if need_key && !key {
                // waiting for a keyframe: skip
            } else {
                need_key = false;
                decodable.push((next_id, key, at.saturating_sub(cap), at));
            }
            next_id += 1;
        }
        let stale = partial.get(&next_id).is_some_and(|f| now_us() - f.first_us > 50_000) || done.keys().next_back().is_some_and(|&l| l > next_id + 2);
        if stale && !done.contains_key(&next_id) {
            partial.remove(&next_id);
            next_id += 1;
            need_key = true;
        }
        if need_key && got_video && last_idr.elapsed() >= Duration::from_millis(250) {
            ph.send(host_addr, Type::Idr, &[]);
            last_idr = Instant::now();
            idrs += 1;
        }
    }
    eprintln!("packets lost on the way (before the simulated drop): {}", (max_seq + 1).saturating_sub(received));
    eprintln!("assembled {} of {} frames through FEC; keyframes at {:?}", done.len(), done.keys().next_back().map_or(0, |l| l + 1), done.iter().filter(|d| d.1 .0).map(|d| *d.0).collect::<Vec<_>>());
    let secs = first_frame_at.map(|t| t.elapsed().as_secs_f64()).unwrap_or(1.0);
    let mut lat: Vec<u64> = decodable.iter().map(|d| d.2).collect();
    lat.sort();
    let p95 = lat.get(lat.len() * 95 / 100).copied().unwrap_or(0);
    eprintln!(
        "loopback: {} decodable frames in {secs:.2}s ({:.1} fps), {idrs} IDR requests, {audio} audio packets, capture→receive p50 {} µs p95 {p95} µs, {w}x{h}",
        decodable.len(),
        decodable.len() as f64 / secs,
        lat.get(lat.len() / 2).copied().unwrap_or(0)
    );
    assert!(decodable.len() >= 12, "only {} decodable frames", decodable.len());
    assert!(decodable[0].1, "decoding starts at a keyframe");
    // The desktop can be static, with only two keepalives per second. Test that video still
    // recovers through packet loss within a few keepalives, regardless of desktop activity.
    let max_gap = decodable.windows(2).map(|p| p[1].3.saturating_sub(p[0].3)).max().unwrap();
    assert!(max_gap < 2_500_000, "stalled for {max_gap} us between decodable frames");
    assert!(p95 < 50_000, "capture→receive p95 {p95} µs");
    drop(session);
}

impl Phone {
    fn addr(&self) -> SocketAddr {
        self.sock.local_addr().unwrap()
    }

    /// PROBEs received until 300 ms of silence.
    fn count_probes(&self) -> usize {
        std::iter::from_fn(|| self.recv()).filter(|(h, p)| h.typ == Type::Probe && p[8..] == [0; 8]).count()
    }
}

fn short_punch(sh: &mut Shared) {
    sh.punch_every = Duration::from_millis(50);
    sh.punch_for = Duration::from_millis(400);
}

#[test]
fn punches_candidates_until_the_first_probe() {
    let (b, c) = (Phone::new(&KEY, 42), Phone::new(&KEY, 42));
    let (sh, host_addr, _, t) = host_with(TIMEOUT, short_punch);
    sh.punch([b.addr(), b.addr()]);
    let n = b.count_probes();
    assert!((5..=10).contains(&n), "~400/50 PROBEs in the window, got {n}");
    assert_eq!(b.count_probes(), 0, "stops after the window");

    // stream.cand: a new candidate restarts the window
    sh.punch([c.addr()]);
    std::thread::sleep(Duration::from_millis(120));
    let mut a = Phone::new(&KEY, 42);
    a.probe(host_addr, 5); // the phone got through from another address
    assert!(a.recv().is_some());
    assert_eq!(sh.peer(), Some(a.addr()));
    let n = c.count_probes();
    assert!((1..=4).contains(&n), "punching stops at the first authenticated PROBE, got {n}");
    b.count_probes(); // b was punched again too
    assert_eq!(c.count_probes() + b.count_probes(), 0);
    stop(&sh, t);
}

#[test]
fn punching_keeps_the_stream_alive_past_the_timeout() {
    let b = Phone::new(&KEY, 42);
    let (sh, _, _, t) = host_with(Duration::from_millis(150), |sh| {
        short_punch(sh);
        sh.punch_for = Duration::from_millis(600);
    });
    sh.punch([b.addr()]);
    std::thread::sleep(Duration::from_millis(400));
    assert!(!t.is_finished(), "still punching");
    std::thread::sleep(Duration::from_millis(400));
    assert!(t.is_finished(), "gave up after the window");
    assert!(sh.stopped());
}

#[test]
fn ready_candidates_in_order() {
    let lan = ["192.168.0.126".to_string(), "10.0.0.2".to_string()];
    let pub_ip = Some(IpAddr::from([203, 0, 113, 7]));
    let refl = Some("203.0.113.7:48998".parse().unwrap());
    assert_eq!(host_cands(&lan, STREAM_PORT, pub_ip, refl), ["192.168.0.126:48998", "10.0.0.2:48998", "203.0.113.7:48998"]);
    let refl = Some("198.51.100.4:6100".parse().unwrap());
    assert_eq!(host_cands(&lan[..1], 50000, pub_ip, refl), ["192.168.0.126:50000", "198.51.100.4:6100"], "UPnP maps only 48998");
}

/// Measures the installed package's build profile without capture or a service restart.
#[test]
#[ignore]
fn packetization_throughput_diagnostic() {
    for size in [16_384, 65_536, 196_608] {
        let data=vec![123u8;size];
        let header=FrameHeader {refresh: false, back: 0, len:size as u32,capture_us:0,keyframe:false,codec:Codec::Hevc};
        let start=Instant::now();
        for i in 0..60 { std::hint::black_box(packetize(i,&header,&data,15)); }
        eprintln!("host packetize bytes={size} mean_ms={:.3}",start.elapsed().as_secs_f64()*1000.0/60.0);
    }
}

/// `stream.size` mid-stream: the video thread reopens the encoder at the new size and announces it
/// with a fresh `stream.ready`, without the session ending.
#[test]
fn resize_mid_stream_announces_the_new_size() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(u32, u32)>::new()));
    let log = seen.clone();
    let notify: Notify = Arc::new(move |m| {
        if let ServerMsg::StreamReady { w, h, .. } = m {
            log.lock().unwrap().push((w, h));
        }
    });
    let p = Params { w: 1280, h: 720, fps: 60, codecs: vec!["h264".into()], max_kbps: 10000, audio: false, cands: vec![], public: None, display: String::new(), gate: None, encoder: Default::default(), rect: Default::default(), chroma444: false, mic: Default::default(), cam: Default::default(), device: String::new(), late_cands: false, smooth: false };
    let (ready, session) = match StreamSession::start(p, IpAddr::from([127, 0, 0, 1]), notify, Box::new(|_| {})) {
        Ok(r) => r,
        Err(e) => return eprintln!("no stream on this PC: {e:?}"),
    };
    let ServerMsg::StreamReady { w, h, .. } = ready else { panic!("{ready:?}") };
    session.resize(640, 360);
    let start = Instant::now();
    let got = loop {
        let now = seen.lock().unwrap().iter().copied().find(|&(sw, sh)| (sw, sh) != (w, h) && sw <= 640 && sh <= 360);
        if now.is_some() || start.elapsed() > Duration::from_secs(8) {
            break now;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(got.is_some(), "no stream.ready at the new size (started at {w}x{h}, saw {:?})", seen.lock().unwrap());
    assert!(session.alive(), "the session keeps running");
    // and back to the display's native size
    session.resize(0, 0);
    let start = Instant::now();
    let native = loop {
        let now = seen.lock().unwrap().iter().skip(1).any(|&(sw, _)| sw > 640);
        if now || start.elapsed() > Duration::from_secs(8) {
            break now;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(native, "no stream.ready back at native size, saw {:?}", seen.lock().unwrap());
    assert!(session.alive());
}

#[test]
fn source_clock_follows_near_equal_display_rates_without_speeding_up_capture() {
    assert_eq!(stream_interval(60,Some((60000,1001))),Duration::from_nanos(16_683_333));
    assert_eq!(stream_interval(30,Some((60000,1001))),Duration::from_nanos(33_366_666));
    assert_eq!(stream_interval(60,Some((144,1))),Duration::from_nanos(16_666_666));
    assert_eq!(stream_interval(60,None),Duration::from_nanos(16_666_666));
    assert_eq!(stream_interval(60,Some((60,0))),Duration::from_nanos(16_666_666));
}
#[test]
fn source_clock_anchors_to_capture_instead_of_thread_wakeup() {
    let now=Instant::now();let budget=Duration::from_millis(10);
    let first=source_deadline(1_000_000,1_001_000,now,budget).unwrap();
    let later=source_deadline(1_000_000,1_004_000,now+Duration::from_millis(3),budget).unwrap();
    assert_eq!(first,later);
    assert!(source_deadline(1_000_000,1_020_000,now,budget).is_none(),"old still image cannot choose the clock phase");
    assert!(source_deadline(1_020_000,1_000_000,now,budget).is_none(),"future timestamp cannot choose the clock phase");
}
#[test]
fn source_clock_samples_the_new_frame_when_capture_is_faster_than_the_stream() {
    let now=Instant::now();let slot=now+Duration::from_millis(10);
    assert!(!source_in_slot(1_000_000,1_000_000,now,slot),"do not encode the old image early");
    assert!(source_in_slot(1_010_000,1_000_000,now,slot));
    assert!(source_in_slot(1_008_500,1_011_000,now+Duration::from_millis(11),slot),"small compositor variation is allowed");
    assert!(!source_in_slot(1_000_000,1_011_000,now+Duration::from_millis(11),slot));
}

#[test]
fn a_pointer_at_rest_is_repeated() {
    let (now, ms) = (Instant::now(), Duration::from_millis);
    let at = (10, 20, true);
    assert!(pointer_due(None, at, now));
    assert!(!pointer_due(Some((at, now)), at, now + ms(499)));
    assert!(pointer_due(Some((at, now)), at, now + ms(500)));
    assert!(pointer_due(Some((at, now)), (10, 20, false), now + ms(1)));
}

#[test]
fn the_send_slot_follows_the_encoder_but_stays_between_5_and_10_ms() {
    let ms = Duration::from_millis;
    let t = Instant::now();
    let mut b = Budget::new(stream_interval(60, None));
    assert_eq!(b.current, ms(10), "starts where it always did");
    for _ in 0..30 { b.add(Duration::from_micros(3_600)); }
    assert_eq!(b.review(t + ms(2_100)), None, "not on a handful of frames");
    for _ in 0..90 { b.add(Duration::from_micros(3_600)); }
    // 3.6 ms of work + 4.5 ms for sending and margin, in whole half milliseconds.
    assert_eq!(b.review(t + ms(4_200)), Some(Duration::from_micros(8_500)));
    assert_eq!(b.review(t + ms(4_300)), None, "reviewed every 2 s");
    // A very fast encoder still keeps the floor.
    for _ in 0..120 { b.add(Duration::from_micros(200)); }
    assert_eq!(b.review(t + ms(6_300)), Some(ms(5)));
    // A slow stretch raises it again, never past 10 ms.
    for _ in 0..120 { b.add(ms(14)); }
    assert_eq!(b.review(t + ms(8_400)), Some(ms(10)));
    // Noise under 1 ms leaves the slots where they are.
    for _ in 0..120 { b.add(Duration::from_micros(5_200)); }
    assert_eq!(b.review(t + ms(10_500)), None);
    // A 30 fps stream: still capped at 10 ms; 240 fps: capped at the frame interval.
    assert_eq!(Budget::new(stream_interval(30, None)).current, ms(10));
    let fast = Budget::new(stream_interval(240, None));
    assert!(fast.current < ms(5));
}

#[test]
fn a_shorter_spread_takes_its_time_off_the_send_slot() {
    let (ms, us) = (Duration::from_millis, Duration::from_micros);
    let t = Instant::now();
    let mut b = Budget::new(stream_interval(60, None));
    for _ in 0..120 { b.add(us(3_600)); }
    assert_eq!(b.review(t + ms(2_100)), Some(us(8_500)));
    assert_eq!(b.spread(1), None, "waits for the review");
    assert_eq!(b.review(t + ms(4_200)), Some(us(6_500)));
    // Back to 3 ms: the packets need the room at once.
    assert_eq!(b.spread(3), Some(us(8_500)));
    assert_eq!(b.spread(3), None);
    for _ in 0..120 { b.add(us(200)); }
    b.spread(1);
    assert_eq!(b.review(t + ms(6_300)), Some(ms(3)));
}
#[test]
fn full_colour_waits_longer_after_each_drop() {
    let secs: Vec<u64> = (1..=6).map(|d| secpar_host_core::speed::colour_back_after(d).as_secs()).collect();
    assert_eq!(secs, [60, 120, 240, 480, 480, 480]);
}

/// A new cap reaches the bitrate control without waiting for a report.
#[test]
fn a_new_bitrate_cap_applies_to_the_running_stream() {
    let (sh, _, _rx, t) = host(TIMEOUT);
    let wait = |want: u32| {
        let start = Instant::now();
        while sh.target.lock().unwrap().kbps != want && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        sh.target.lock().unwrap().kbps
    };
    *sh.limit.lock().unwrap() = Some((4_000, 0));
    assert_eq!(wait(4_000), 4_000);
    *sh.limit.lock().unwrap() = Some((40_000, 18_000));
    assert_eq!(wait(18_000), 18_000, "full colour starts at the bitrate it needs");
    stop(&sh, t);
}

/// A stream on 127.0.0.1 and a viewer that counts its video frames: (frames, key frames, last id).
struct Watched {
    session: StreamSession,
    ready: Arc<Mutex<Vec<(u32, bool, u32)>>>,
    /// The height its last `stream.ready` gave.
    height: Arc<AtomicU32>,
    frames: Arc<Mutex<(u32, u32, u32)>>,
    done: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Watched {
    /// None without a desktop or an encoder.
    fn start(fps: u32, max_kbps: u32, chroma444: bool) -> Option<Watched> {
        Self::sized((1280, 720), fps, max_kbps, chroma444)
    }

    fn sized((w, h): (u32, u32), fps: u32, max_kbps: u32, chroma444: bool) -> Option<Watched> {
        let p = Params { w, h, fps, codecs: vec!["h264".into()], max_kbps, audio: false, cands: vec![], public: None, display: String::new(), gate: None, encoder: Default::default(), rect: Default::default(), chroma444, mic: Default::default(), cam: Default::default(), device: String::new(), late_cands: false, smooth: false };
        let ready = Arc::new(Mutex::new(Vec::new()));
        let (log, height) = (ready.clone(), Arc::new(AtomicU32::new(0)));
        let tall = height.clone();
        let notify: Notify = Arc::new(move |m| {
            if let ServerMsg::StreamReady { fps, chroma, session, h, .. } = m {
                tall.store(h, Ordering::Relaxed);
                log.lock().unwrap().push((fps, chroma.is_some(), session));
            }
        });
        let (first, session) = StreamSession::start(p, IpAddr::from([127, 0, 0, 1]), notify, Box::new(|_| {})).map_err(|e| eprintln!("no stream on this PC: {e:?}")).ok()?;
        let ServerMsg::StreamReady { port, session: sid, key, fps, chroma, h, .. } = first else { panic!("{first:?}") };
        ready.lock().unwrap().push((fps, chroma.is_some(), sid));
        let _ = height.compare_exchange(0, h, Ordering::Relaxed, Ordering::Relaxed);
        let mut ph = Phone::new(&STANDARD.decode(key).unwrap().try_into().unwrap(), sid);
        ph.sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let (frames, done) = (Arc::new(Mutex::new((0, 0, 0))), Arc::new(AtomicBool::new(false)));
        let (count, end) = (frames.clone(), done.clone());
        let worker = std::thread::spawn(move || {
            let (host, mut probe, mut last) = (SocketAddr::from(([127, 0, 0, 1], port)), Instant::now() - Duration::from_secs(1), None::<u32>);
            while !end.load(Ordering::Relaxed) {
                if probe.elapsed() > Duration::from_millis(200) {
                    ph.probe(host, 1);
                    probe = Instant::now();
                }
                let Some((h, p)) = ph.recv() else { continue };
                if h.typ == Type::Video && h.frag == 0 {
                    assert!(last.is_none_or(|l| h.frame_id > l), "frame {} after {last:?}", h.frame_id);
                    last = Some(h.frame_id);
                    let key = FrameHeader::decode(&p).is_some_and(|f| f.keyframe);
                    let mut c = count.lock().unwrap();
                    *c = (c.0 + 1, c.1 + key as u32, h.frame_id);
                }
            }
        });
        Some(Watched { session, ready, height, frames, done, worker: Some(worker) })
    }

    fn frames(&self) -> u32 {
        self.frames.lock().unwrap().0
    }

    fn keys(&self) -> u32 {
        self.frames.lock().unwrap().1
    }

    /// The newest `stream.ready` once it matches, or whatever is there after 8 s.
    fn wait(&self, fps: u32, colour: bool) -> (u32, bool, u32) {
        let start = Instant::now();
        loop {
            let now = *self.ready.lock().unwrap().last().unwrap();
            if (now.0, now.1) == (fps, colour) || start.elapsed() > Duration::from_secs(8) {
                return now;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        let ok = self.worker.take().unwrap().join().is_ok();
        assert!(ok || std::thread::panicking(), "the viewer saw frames out of order");
    }
}

/// `stream.rate` on a running stream: the same session goes on with the new rate and colour, and
/// video keeps coming.
#[test]
#[ignore = "Requires an unlocked Windows desktop and a hardware encoder; run explicitly"]
fn rates_and_colour_change_without_a_new_session() {
    let Some(w) = Watched::start(60, 20_000, false) else { return };
    std::thread::sleep(Duration::from_secs(2));
    let (session, keys) = (w.ready.lock().unwrap()[0].2, w.keys());
    assert!(w.frames() > 0, "no video at the start");
    for (fps, max_kbps, chroma444) in [(30, 20_000, false), (60, 40_000, false), (60, 40_000, true), (60, 40_000, false)] {
        let (before, keys) = (w.frames(), w.keys());
        let t0 = Instant::now();
        w.session.set_rate(Rate { fps, max_kbps, chroma444, smooth: false });
        assert_eq!(w.wait(fps, chroma444), (fps, chroma444, session));
        let took = t0.elapsed();
        std::thread::sleep(Duration::from_secs(1));
        assert!(w.frames() > before, "no video after {fps} fps, full colour {chroma444}");
        eprintln!("{fps} fps, {max_kbps} kbps, full colour {chroma444}: answered in {} ms, {} key frames", took.as_millis(), w.keys() - keys);
    }
    eprintln!("key frames before the changes: {keys}");
    assert!(w.session.alive());
}

/// One viewer in full colour and one without share the capture, each with its own encoder; a third
/// joins and leaves. Ids only ever go up for each (checked in [`Watched`]).
#[test]
#[ignore = "Requires an unlocked Windows desktop and a hardware encoder; run explicitly"]
fn viewers_with_and_without_full_colour_watch_together() {
    let Some(a) = Watched::start(60, 40_000, true) else { return };
    std::thread::sleep(Duration::from_secs(1));
    let b = Watched::start(60, 10_000, false).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(SharedCapture::active_source_count(), 1, "both share one capture");
    let c = Watched::start(60, 40_000, true).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    eprintln!("frames: {} full colour, {} 4:2:0, {} full colour", a.frames(), b.frames(), c.frames());
    assert!(a.frames() > 0 && b.frames() > 0 && c.frames() > 0);
    assert!(!b.ready.lock().unwrap().last().unwrap().1, "the viewer without full colour gets 4:2:0");
    drop(c);
    let before = (a.frames(), b.frames());
    std::thread::sleep(Duration::from_secs(1));
    assert!(a.frames() > before.0 && b.frames() > before.1, "video goes on after one leaves");
}

/// A phone and a computer on one screen: each has the size and frame rate it asked for, whoever came
/// first, and a change by one leaves the other's picture alone.
#[test]
#[ignore = "Requires an unlocked Windows desktop that moves and a hardware encoder; run explicitly"]
fn each_viewer_has_its_own_size_and_frame_rate() {
    let Some(phone) = Watched::sized((1280, 720), 30, 10_000, false) else { return };
    std::thread::sleep(Duration::from_secs(1));
    let pc = Watched::sized((1920, 1080), 60, 40_000, false).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let tall = |w: &Watched| w.height.load(Ordering::Relaxed);
    assert_eq!((tall(&phone), tall(&pc)), (720, 1080));
    assert_eq!((phone.wait(30, false).0, pc.wait(60, false).0), (30, 60));
    assert_eq!(SharedCapture::active_source_count(), 1, "both share one capture");
    let before = (phone.frames(), pc.frames(), phone.keys());
    std::thread::sleep(Duration::from_secs(4));
    eprintln!("in 4 s: {} frames at 720p30, {} at 1080p60", phone.frames() - before.0, pc.frames() - before.1);
    pc.session.resize(1600, 900);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!((tall(&phone), tall(&pc)), (720, 900));
    assert_eq!(phone.keys(), before.2, "the other one's change costs no key frame");
    // The one with the higher rate leaves, and the phone's picture goes on as it was.
    drop(pc);
    let before = phone.frames();
    std::thread::sleep(Duration::from_secs(2));
    assert!(phone.frames() > before && tall(&phone) == 720 && phone.wait(30, false).0 == 30);
}

#[test]
fn a_viewer_whose_sending_is_behind_waits_for_one_key_frame() {
    let sh = Arc::new(Shared::new(UdpSocket::bind("127.0.0.1:0").unwrap(), &[7; 32], 1, Bitrate::new(3000, 0).target()));
    *sh.peer.lock().unwrap() = Some("127.0.0.1:9".parse().unwrap());
    let p = Params { w: 640, h: 360, fps: 30, codecs: vec!["h264".into()], max_kbps: 3000, audio: false, cands: vec![], public: None, display: String::new(), gate: None, encoder: Default::default(), rect: Default::default(), chroma444: false, mic: Default::default(), cam: Default::default(), device: Default::default(), late_cands: false, smooth: false };
    let ready = ReadyInfo { codec: Codec::H264, fps: 30, port: 0, session: 1, key: String::new(), cands: vec![] };
    let (out, queue) = std::sync::mpsc::sync_channel::<Outgoing>(3);
    let mut m = Member { sh: sh.clone(), p, notify: Arc::new(|_| {}), ready, out, announced: None, started: false, key_asked: false, cursor: None, asked: false, next_id: None, behind: false };
    let packets = Arc::new(Vec::new());
    for id in 0..4 {
        m.deliver(&packets, Instant::now(), (0, 0), id, id == 0);
    }
    assert!(m.behind && !m.catches_up(), "no room for a key frame yet");
    for _ in 0..3 {
        queue.try_recv().unwrap();
        sh.waiting.fetch_sub(1, Ordering::Relaxed);
    }
    m.deliver(&packets, Instant::now(), (0, 0), 4, false);
    assert!(queue.try_recv().is_err(), "it can't be shown without the lost one");
    assert!(m.catches_up() && !m.catches_up(), "asked for once");
    m.deliver(&packets, Instant::now(), (0, 0), 5, true);
    m.deliver(&packets, Instant::now(), (0, 0), 6, false);
    assert_eq!(queue.try_iter().count(), 2);
}

#[test]
fn a_stream_starting_again_waits_for_its_old_slot() {
    let slots: Arc<secpar_host_core::limits::StreamSlots> = Default::default();
    let mut held: Vec<_> = std::iter::from_fn(|| slots.try_acquire()).collect();
    assert!(free_slot(&slots, Duration::from_millis(50)).is_none());
    let old = held.pop();
    let ending = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(old);
    });
    assert!(free_slot(&slots, Duration::from_secs(5)).is_some());
    ending.join().unwrap();
}
