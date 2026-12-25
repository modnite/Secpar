//! The host pointer from the frames' metadata (`CursorMode::Metadata`), sent to every viewer as
//! soon as the compositor reports it: positions as `cursor` packets, shapes as `cursor.shape`, like
//! a Windows host does. Clients then draw the host's shape or their own arrow (their Cursor setting).
use super::*;
use crate::pwscreen::{Hub, Pointer, Shape};

/// The newest pointer position on its way to one viewer. Its own thread sends it: the reports come
/// on the thread that hands over the screen's frames, which must not wait for one viewer's network.
#[derive(Default)]
pub(super) struct Mail {
    newest: Mutex<Option<[u8; 5]>>,
    came: std::sync::Condvar,
}
impl Mail {
    fn post(&self, packet: [u8; 5]) {
        *self.newest.lock().unwrap() = Some(packet);
        self.came.notify_one();
    }
}

/// Starts a viewer's pointer thread, which ends with its stream.
pub(super) fn mail(shared: &Arc<Shared>) -> Arc<Mail> {
    let mail = Arc::new(Mail::default());
    let (from, shared) = (mail.clone(), shared.clone());
    std::thread::spawn(move || {
        while !shared.stop.load(Ordering::Relaxed) {
            let waiting = from.newest.lock().unwrap();
            let packet = from.came.wait_timeout_while(waiting, Duration::from_millis(200), |p| p.is_none()).unwrap().0.take();
            if let Some(packet) = packet {
                shared.send(header(Type::Cursor, 0), &packet);
            }
        }
    });
    mail
}

#[derive(Clone)]
pub(super) struct Target {
    pub pointer: Arc<Mail>,
    pub out: Outbox,
    pub picture: Arc<AtomicU64>,
}

fn picture(t: &Target) -> (u32, u32) {
    let p = t.picture.load(Ordering::Relaxed);
    ((p >> 32) as u32, p as u32)
}

/// A position in `frame` pixels as a `cursor` packet for a `picture`-sized stream.
pub(super) fn packet(x: i32, y: i32, visible: bool, frame: (u32, u32), picture: (u32, u32)) -> [u8; 5] {
    let scale = |v: i32, f: u32, p: u32| if f == 0 { v } else { (v as i64 * p as i64 / f as i64) as i32 };
    let (x, y) = (scale(x, frame.0, picture.0), scale(y, frame.1, picture.1));
    let mut packet = [0u8; 5];
    packet[..2].copy_from_slice(&(x.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_be_bytes());
    packet[2..4].copy_from_slice(&(y.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_be_bytes());
    packet[4] = visible as u8;
    packet
}

/// `cursor.shape` at the picture's scale: a desktop streamed smaller gets a pointer as much smaller.
pub(super) fn shape_message(shape: &Shape, frame_width: u32, picture_width: u32) -> Option<ServerMsg> {
    let scale = if frame_width == 0 || picture_width == 0 { 1.0 } else { picture_width as f32 / frame_width as f32 };
    let (png, hx, hy) = crate::pwscreen::png(shape, scale)?;
    Some(ServerMsg::CursorShape { png: STANDARD.encode(png), hx, hy, name: shape.name.map(str::to_owned) })
}

fn tell(targets: &[Target], p: &Pointer, frame_width: u32) {
    match p {
        Pointer::At { x, y, visible, frame } => {
            for t in targets {
                t.pointer.post(packet(*x, *y, *visible, *frame, picture(t)));
            }
        }
        Pointer::Shape(shape) => {
            // Viewers of one picture share one encoding.
            let mut made: Vec<(u32, Option<ServerMsg>)> = Vec::new();
            for t in targets {
                let width = picture(t).0;
                let msg = match made.iter().find(|(w, _)| *w == width) {
                    Some((_, m)) => m.clone(),
                    None => {
                        let m = shape_message(shape, frame_width, width);
                        made.push((width, m.clone()));
                        m
                    }
                };
                if let Some(msg) = msg {
                    t.out.send(msg);
                }
            }
        }
    }
}

/// Starts sending the hub's reports to `targets`; the id stops it (`Hub::unlisten`).
pub(super) fn forward(hub: &Arc<Hub>, targets: Arc<Mutex<Vec<Target>>>) -> u64 {
    let weak = Arc::downgrade(hub);
    hub.listen(move |p| {
        let frame_width = weak.upgrade().map_or(0, |h| h.frame().0);
        let now = targets.lock().unwrap().clone();
        tell(&now, p, frame_width);
    })
}

/// The last position again, for viewers that joined since or lost the packet.
pub(super) fn repeat(hub: &Hub, targets: &Mutex<Vec<Target>>) {
    if let Some(at) = hub.at() {
        let now = targets.lock().unwrap().clone();
        tell(&now, &at, hub.frame().0);
    }
}

/// The pointer a new viewer starts with: the host's last shape, or a plain arrow until one comes.
pub(super) fn first_shape(hub: &Hub, picture_width: u32) -> ServerMsg {
    hub.shape()
        .and_then(|s| shape_message(&s, hub.frame().0, picture_width))
        .unwrap_or_else(|| ServerMsg::CursorShape { png: STANDARD.encode(include_bytes!("../arrow.png")), hx: 1, hy: 1, name: Some("default".into()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_land_on_the_same_spot_of_a_smaller_picture() {
        let p = packet(960, 540, true, (1920, 1080), (1280, 720));
        assert_eq!((i16::from_be_bytes([p[0], p[1]]), i16::from_be_bytes([p[2], p[3]]), p[4]), (640, 360, 1));
        let p = packet(5, 5, false, (0, 0), (1280, 720));
        assert_eq!((i16::from_be_bytes([p[0], p[1]]), p[4]), (5, 0));
    }

    #[test]
    fn a_viewer_whose_network_is_stuck_keeps_the_pointer_from_nobody() {
        let viewer = || {
            let shared = crate::stream::tests::synthetic_shared();
            let at = UdpSocket::bind("127.0.0.1:0").unwrap();
            at.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            *shared.peer.lock().unwrap() = Some(at.local_addr().unwrap());
            (Target { pointer: mail(&shared), out: Outbox::pair().0, picture: Arc::default() }, shared, at)
        };
        let ((a, stuck, _at_a), (b, fine, at_b)) = (viewer(), viewer());
        let held = stuck.peer.lock().unwrap(); // its sending hangs
        let started = Instant::now();
        for x in 0..50 {
            tell(&[a.clone(), b.clone()], &Pointer::At { x, y: 1, visible: true, frame: (0, 0) }, 0);
        }
        assert!(started.elapsed() < Duration::from_millis(500));
        let mut last = 0;
        while last != 49 {
            let mut buf = [0u8; 2048];
            let n = at_b.recv(&mut buf).expect("the newest position arrives");
            let (_, p) = fine.crypt.open(Dir::HostToPhone, &buf[..n]).unwrap();
            last = i16::from_be_bytes([p[0], p[1]]);
        }
        drop(held);
        [stuck, fine].iter().for_each(|s| s.stop.store(true, Ordering::Relaxed));
    }

    #[test]
    fn a_new_viewer_gets_the_hosts_shape_or_an_arrow() {
        let hub = Hub::default();
        assert!(matches!(first_shape(&hub, 1280), ServerMsg::CursorShape { hx: 1, hy: 1, .. }));
        hub.report(Some((1, 1)), Some(Shape { rgba: vec![255; 32 * 32 * 4], width: 32, height: 32, hx: 10, hy: 4, name: None }), (1920, 1080));
        assert!(matches!(first_shape(&hub, 960), ServerMsg::CursorShape { hx: 5, hy: 2, name: None, .. }));
    }
}
