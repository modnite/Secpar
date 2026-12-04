//! DualShock 4 and DualSense controllers through /dev/uhid. The kernel's hid-playstation driver
//! binds to them as to real USB pads, so games, Steam and SDL see Sony controllers with rumble.
//!
//! The HID report descriptors and feature-report answers come from VIIPER (GPL-3.0,
//! github.com/Alia5/VIIPER, device/dualshock4 and device/dualsense), which Windows hosts use; the
//! descriptor bytes were produced by VIIPER's own encoder.

use secpar_host_core::pad::{PadKind, PadState, Rumble, Target};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

const UHID_DESTROY: u32 = 1;
const UHID_OUTPUT: u32 = 6;
const UHID_GET_REPORT: u32 = 9;
const UHID_GET_REPORT_REPLY: u32 = 10;
const UHID_CREATE2: u32 = 11;
const UHID_INPUT2: u32 = 12;
const UHID_SET_REPORT: u32 = 13;
const UHID_SET_REPORT_REPLY: u32 = 14;
/// sizeof(struct uhid_event): the type, then the largest request (uhid_create2_req).
const EVENT_SIZE: usize = 4 + 128 + 64 + 64 + 2 + 2 + 4 + 4 + 4 + 4 + 4096;
const BUS_USB: u16 = 0x03;

const DS4_DESCRIPTOR: [u8; 509] = [
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32,
    0x09, 0x35, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x04, 0x81, 0x02, 0x09, 0x39, 0x15,
    0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3b, 0x01, 0x65, 0x14, 0x75, 0x04, 0x95, 0x01, 0x81, 0x42,
    0x65, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x0e, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0e,
    0x81, 0x02, 0x06, 0x00, 0xff, 0x09, 0x20, 0x75, 0x06, 0x95, 0x01, 0x15, 0x00, 0x25, 0x7f, 0x81,
    0x02, 0x05, 0x01, 0x09, 0x33, 0x09, 0x34, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x02,
    0x81, 0x02, 0x06, 0x00, 0xff, 0x09, 0x21, 0x95, 0x36, 0x81, 0x02, 0x85, 0x05, 0x09, 0x22, 0x95,
    0x1f, 0x91, 0x02, 0x85, 0x04, 0x09, 0x23, 0x95, 0x24, 0xb1, 0x02, 0x85, 0x02, 0x09, 0x24, 0x95,
    0x24, 0xb1, 0x02, 0x85, 0x08, 0x09, 0x25, 0x95, 0x03, 0xb1, 0x02, 0x85, 0x10, 0x09, 0x26, 0x95,
    0x04, 0xb1, 0x02, 0x85, 0x11, 0x09, 0x27, 0x95, 0x02, 0xb1, 0x02, 0x85, 0x12, 0x06, 0x02, 0xff,
    0x09, 0x21, 0x95, 0x0f, 0xb1, 0x02, 0x85, 0x13, 0x09, 0x22, 0x95, 0x16, 0xb1, 0x02, 0x85, 0x14,
    0x06, 0x05, 0xff, 0x09, 0x20, 0x95, 0x10, 0xb1, 0x02, 0x85, 0x15, 0x09, 0x21, 0x95, 0x2c, 0xb1,
    0x02, 0x06, 0x80, 0xff, 0x85, 0x80, 0x09, 0x20, 0x95, 0x06, 0xb1, 0x02, 0x85, 0x81, 0x09, 0x21,
    0x95, 0x06, 0xb1, 0x02, 0x85, 0x82, 0x09, 0x22, 0x95, 0x05, 0xb1, 0x02, 0x85, 0x83, 0x09, 0x23,
    0x95, 0x01, 0xb1, 0x02, 0x85, 0x84, 0x09, 0x24, 0x95, 0x04, 0xb1, 0x02, 0x85, 0x85, 0x09, 0x25,
    0x95, 0x06, 0xb1, 0x02, 0x85, 0x86, 0x09, 0x26, 0x95, 0x06, 0xb1, 0x02, 0x85, 0x87, 0x09, 0x27,
    0x95, 0x23, 0xb1, 0x02, 0x85, 0x88, 0x09, 0x28, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x89, 0x09, 0x29,
    0x95, 0x02, 0xb1, 0x02, 0x85, 0x90, 0x09, 0x30, 0x95, 0x05, 0xb1, 0x02, 0x85, 0x91, 0x09, 0x31,
    0x95, 0x03, 0xb1, 0x02, 0x85, 0x92, 0x09, 0x32, 0x95, 0x03, 0xb1, 0x02, 0x85, 0x93, 0x09, 0x33,
    0x95, 0x0c, 0xb1, 0x02, 0x85, 0x94, 0x09, 0x34, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xa0, 0x09, 0x40,
    0x95, 0x06, 0xb1, 0x02, 0x85, 0xa1, 0x09, 0x41, 0x95, 0x01, 0xb1, 0x02, 0x85, 0xa2, 0x09, 0x42,
    0x95, 0x01, 0xb1, 0x02, 0x85, 0xa3, 0x09, 0x43, 0x95, 0x30, 0xb1, 0x02, 0x85, 0xa4, 0x09, 0x44,
    0x95, 0x0d, 0xb1, 0x02, 0x85, 0xf0, 0x09, 0x47, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf1, 0x09, 0x48,
    0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf2, 0x09, 0x49, 0x95, 0x0f, 0xb1, 0x02, 0x85, 0xa7, 0x09, 0x4a,
    0x95, 0x01, 0xb1, 0x02, 0x85, 0xa8, 0x09, 0x4b, 0x95, 0x01, 0xb1, 0x02, 0x85, 0xa9, 0x09, 0x4c,
    0x95, 0x08, 0xb1, 0x02, 0x85, 0xaa, 0x09, 0x4e, 0x95, 0x01, 0xb1, 0x02, 0x85, 0xab, 0x09, 0x4f,
    0x95, 0x39, 0xb1, 0x02, 0x85, 0xac, 0x09, 0x50, 0x95, 0x39, 0xb1, 0x02, 0x85, 0xad, 0x09, 0x51,
    0x95, 0x0b, 0xb1, 0x02, 0x85, 0xae, 0x09, 0x52, 0x95, 0x01, 0xb1, 0x02, 0x85, 0xaf, 0x09, 0x53,
    0x95, 0x02, 0xb1, 0x02, 0x85, 0xb0, 0x09, 0x54, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xe0, 0x09, 0x57,
    0x95, 0x02, 0xb1, 0x02, 0x85, 0xb3, 0x09, 0x55, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xb4, 0x09, 0x55,
    0x95, 0x3f, 0xb1, 0x02, 0x85, 0xb5, 0x09, 0x56, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xd0, 0x09, 0x58,
    0x95, 0x3f, 0xb1, 0x02, 0x85, 0xd4, 0x09, 0x59, 0x95, 0x3f, 0xb1, 0x02, 0xc0,
];

const DS5_DESCRIPTOR: [u8; 275] = [
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32,
    0x09, 0x35, 0x09, 0x33, 0x09, 0x34, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x06, 0x81,
    0x02, 0x06, 0x00, 0xff, 0x09, 0x20, 0x95, 0x01, 0x81, 0x02, 0x05, 0x01, 0x09, 0x39, 0x15, 0x00,
    0x25, 0x07, 0x35, 0x00, 0x46, 0x3b, 0x01, 0x65, 0x14, 0x75, 0x04, 0x95, 0x01, 0x81, 0x42, 0x65,
    0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x0f, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0f, 0x81,
    0x02, 0x06, 0x00, 0xff, 0x09, 0x21, 0x95, 0x0d, 0x81, 0x02, 0x06, 0x00, 0xff, 0x09, 0x22, 0x15,
    0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x34, 0x81, 0x02, 0x85, 0x02, 0x09, 0x23, 0x95, 0x2f,
    0x91, 0x02, 0x85, 0x05, 0x09, 0x33, 0x95, 0x28, 0xb1, 0x02, 0x85, 0x08, 0x09, 0x34, 0x95, 0x2f,
    0xb1, 0x02, 0x85, 0x09, 0x09, 0x24, 0x95, 0x13, 0xb1, 0x02, 0x85, 0x0a, 0x09, 0x25, 0x95, 0x1a,
    0xb1, 0x02, 0x85, 0x20, 0x09, 0x26, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x21, 0x09, 0x27, 0x95, 0x04,
    0xb1, 0x02, 0x85, 0x22, 0x09, 0x40, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x80, 0x09, 0x28, 0x95, 0x3f,
    0xb1, 0x02, 0x85, 0x81, 0x09, 0x29, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x82, 0x09, 0x2a, 0x95, 0x09,
    0xb1, 0x02, 0x85, 0x83, 0x09, 0x2b, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x84, 0x09, 0x2c, 0x95, 0x3f,
    0xb1, 0x02, 0x85, 0x85, 0x09, 0x2d, 0x95, 0x02, 0xb1, 0x02, 0x85, 0xa0, 0x09, 0x2e, 0x95, 0x01,
    0xb1, 0x02, 0x85, 0xe0, 0x09, 0x2f, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf0, 0x09, 0x30, 0x95, 0x3f,
    0xb1, 0x02, 0x85, 0xf1, 0x09, 0x31, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf2, 0x09, 0x32, 0x95, 0x0f,
    0xb1, 0x02, 0x85, 0xf4, 0x09, 0x35, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf5, 0x09, 0x36, 0x95, 0x03,
    0xb1, 0x02, 0xc0,
];


/// Whether this user may create uhid devices (the Secpar package grants /dev/uhid to the person
/// signed in at the seat).
pub fn available() -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/uhid").is_ok()
}

struct Shared {
    fd: OwnedFd,
    kind: PadKind,
    mac: [u8; 6],
    seq: Mutex<u8>,
}

impl Shared {
    fn write_event(&self, event: &[u8]) -> bool {
        let mut buf = vec![0u8; EVENT_SIZE];
        buf[..event.len()].copy_from_slice(event);
        // SAFETY: a valid descriptor and a buffer of the length passed.
        let n = unsafe { libc::write(self.fd.as_raw_fd(), buf.as_ptr().cast(), buf.len()) };
        n == buf.len() as isize
    }

    fn feature(&self, id: u8) -> Option<Vec<u8>> {
        let mac = self.mac;
        Some(match (self.kind, id) {
            // Calibration: bias(pitch, yaw, roll), gyro plus/minus (x, y, z), gyro speed, accel plus/minus.
            (PadKind::Ds4, 0x02) => calibration(0x02, 37, [0, 0, 0, 1024, -1024, 1024, -1024, 1024, -1024, 64, 64, 8192, -8192, 8192, -8192, 8192, -8192]),
            (PadKind::Ds4, 0x12) => {
                let mut r = vec![0u8; 16];
                r[0] = 0x12;
                r[1..7].copy_from_slice(&mac);
                r
            }
            (PadKind::Ds4, 0xa3) => {
                let mut r = vec![0u8; 49];
                r[0] = 0xa3;
                r[1..12].copy_from_slice(b"Sep 21 2018");
                r[16..24].copy_from_slice(b"04:50:51");
                r[47] = 1;
                r
            }
            (PadKind::DualSense, 0x05) => {
                let mut r = calibration(0x05, 41, [0, 0, 0, 8192, -8192, 8192, -8192, 8192, -8192, 500, 500, 8192, -8192, 8192, -8192, 8192, -8192]);
                r[35] = 0x0b;
                r
            }
            (PadKind::DualSense, 0x09) => {
                let mut r = vec![0u8; 20];
                r[0] = 0x09;
                r[1..7].copy_from_slice(&mac);
                r
            }
            (PadKind::DualSense, 0x20) => {
                let mut r = vec![0u8; 64];
                r[0] = 0x20;
                r[1..12].copy_from_slice(b"Jun 19 2023");
                r[12..20].copy_from_slice(b"14:47:34");
                // Hardware 0x00000415, firmware 0x0110002a, update version 0x0630 (vibration v2).
                r[24..28].copy_from_slice(&0x0000_0415u32.to_le_bytes());
                r[28..32].copy_from_slice(&0x0110_002au32.to_le_bytes());
                r[44..46].copy_from_slice(&0x0630u16.to_le_bytes());
                r
            }
            _ => return None,
        })
    }

    fn input(&self, s: &PadState) -> bool {
        let report = match self.kind {
            PadKind::DualSense => dualsense_report(s, self.next_seq()),
            _ => ds4_report(s, self.next_seq()),
        };
        let mut ev = Vec::with_capacity(6 + report.len());
        ev.extend_from_slice(&UHID_INPUT2.to_ne_bytes());
        ev.extend_from_slice(&(report.len() as u16).to_ne_bytes());
        ev.extend_from_slice(&report);
        self.write_event(&ev)
    }

    fn next_seq(&self) -> u8 {
        let mut seq = self.seq.lock().unwrap();
        *seq = seq.wrapping_add(1);
        *seq
    }
}

fn calibration(id: u8, len: usize, values: [i16; 17]) -> Vec<u8> {
    let mut r = vec![0u8; len];
    r[0] = id;
    for (i, v) in values.iter().enumerate() {
        r[1 + i * 2..3 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
    r
}

const A: u16 = 0x1000;
const B: u16 = 0x2000;
const X: u16 = 0x4000;
const Y: u16 = 0x8000;

/// XInput stick to the 0..255 report value; PlayStation Y grows downward.
fn axis(v: i16) -> u8 {
    ((v as i32 + 32768) >> 8) as u8
}
fn axis_down(v: i16) -> u8 {
    255 - axis(v)
}

/// The hat value of the d-pad bits (XInput order up, down, left, right): 0 up, clockwise, 8 none.
fn hat(btn: u16) -> u8 {
    match (btn & 1 != 0, btn & 8 != 0, btn & 2 != 0, btn & 4 != 0) {
        (true, true, _, _) => 1,
        (_, true, true, _) => 3,
        (_, _, true, true) => 5,
        (true, _, _, true) => 7,
        (true, ..) => 0,
        (_, true, ..) => 2,
        (_, _, true, _) => 4,
        (.., true) => 6,
        _ => 8,
    }
}

/// Face buttons and the d-pad (byte 5 of the DualShock 4 report, byte 8 of the DualSense one).
fn face(btn: u16) -> u8 {
    hat(btn) | if btn & X != 0 { 0x10 } else { 0 } | if btn & A != 0 { 0x20 } else { 0 } | if btn & B != 0 { 0x40 } else { 0 } | if btn & Y != 0 { 0x80 } else { 0 }
}

/// Shoulders, triggers as buttons, Share/Create, Options, stick clicks.
fn shoulders(s: &PadState) -> u8 {
    let b = s.btn;
    (if b & 0x0100 != 0 { 0x01 } else { 0 })
        | (if b & 0x0200 != 0 { 0x02 } else { 0 })
        | (if s.lt > 0 { 0x04 } else { 0 })
        | (if s.rt > 0 { 0x08 } else { 0 })
        | (if b & 0x0020 != 0 { 0x10 } else { 0 })
        | (if b & 0x0010 != 0 { 0x20 } else { 0 })
        | (if b & 0x0040 != 0 { 0x40 } else { 0 })
        | (if b & 0x0080 != 0 { 0x80 } else { 0 })
}

fn ds4_report(s: &PadState, seq: u8) -> Vec<u8> {
    let mut b = vec![0u8; 64];
    b[0] = 0x01;
    b[1] = axis(s.lx);
    b[2] = axis_down(s.ly);
    b[3] = axis(s.rx);
    b[4] = axis_down(s.ry);
    b[5] = face(s.btn);
    b[6] = shoulders(s);
    b[7] = (if s.btn & 0x0400 != 0 { 0x01 } else { 0 }) | ((seq & 0x3f) << 2);
    b[8] = s.lt;
    b[9] = s.rt;
    b[12] = 0x09;
    b[30] = 0x1b; // cable connected, battery full
    b[33] = 0x01;
    b[35] = 0x80; // no touch
    b[39] = 0x80;
    b
}

fn dualsense_report(s: &PadState, seq: u8) -> Vec<u8> {
    let mut b = vec![0u8; 64];
    b[0] = 0x01;
    b[1] = axis(s.lx);
    b[2] = axis_down(s.ly);
    b[3] = axis(s.rx);
    b[4] = axis_down(s.ry);
    b[5] = s.lt;
    b[6] = s.rt;
    b[7] = seq;
    b[8] = face(s.btn);
    b[9] = shoulders(s);
    b[10] = if s.btn & 0x0400 != 0 { 0x01 } else { 0 };
    b[33] = 0x80; // no touch
    b[37] = 0x80;
    b[53] = 0x2a; // charging, battery full
    b
}

/// One plugged controller. Dropping it destroys the uhid device.
pub struct Pad {
    shared: Arc<Shared>,
}

impl Target for Pad {
    fn update(&mut self, s: &PadState) -> bool {
        self.shared.input(s)
    }
}

impl Drop for Pad {
    fn drop(&mut self) {
        self.shared.write_event(&UHID_DESTROY.to_ne_bytes());
    }
}

/// A distinct locally administered MAC per pad: hid-playstation refuses a second device with the
/// same address.
fn new_mac(id: u8) -> [u8; 6] {
    let mut r = [0u8; 4];
    let _ = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut r));
    [0x02, 0x5e, r[0], r[1], r[2], r[3] ^ id]
}

/// Creates a DualShock 4 or DualSense. Kernel requests (feature reports for calibration, pairing
/// and firmware, and rumble output) are answered on a thread of its own.
pub fn plug(id: u8, kind: PadKind, rumble: Rumble) -> Option<Box<dyn Target>> {
    let (descriptor, product, name): (&[u8], u32, &str) = match kind {
        PadKind::Ds4 => (&DS4_DESCRIPTOR, 0x09cc, "Sony Interactive Entertainment Wireless Controller"),
        PadKind::DualSense => (&DS5_DESCRIPTOR, 0x0ce6, "Sony Interactive Entertainment DualSense Wireless Controller"),
        _ => return None,
    };
    let file = std::fs::OpenOptions::new().read(true).write(true).open("/dev/uhid").ok()?;
    // SAFETY: the descriptor comes from the file just opened and is owned from here on.
    let fd = unsafe { OwnedFd::from_raw_fd(std::os::fd::IntoRawFd::into_raw_fd(file)) };
    let shared = Arc::new(Shared { fd, kind, mac: new_mac(id), seq: Mutex::new(0) });
    let mut create = vec![0u8; EVENT_SIZE];
    create[0..4].copy_from_slice(&UHID_CREATE2.to_ne_bytes());
    let name = format!("{name} (Secpar {id})");
    create[4..4 + name.len().min(127)].copy_from_slice(&name.as_bytes()[..name.len().min(127)]);
    let mac = shared.mac;
    let uniq = format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", mac[5], mac[4], mac[3], mac[2], mac[1], mac[0]);
    create[4 + 128 + 64..4 + 128 + 64 + uniq.len()].copy_from_slice(uniq.as_bytes());
    let at = 4 + 128 + 64 + 64;
    create[at..at + 2].copy_from_slice(&(descriptor.len() as u16).to_ne_bytes());
    create[at + 2..at + 4].copy_from_slice(&BUS_USB.to_ne_bytes());
    create[at + 4..at + 8].copy_from_slice(&0x054cu32.to_ne_bytes());
    create[at + 8..at + 12].copy_from_slice(&product.to_ne_bytes());
    create[at + 12..at + 16].copy_from_slice(&0x0100u32.to_ne_bytes());
    create[at + 20..at + 20 + descriptor.len()].copy_from_slice(descriptor);
    if !shared.write_event(&create) {
        return None;
    }
    let reader = shared.clone();
    std::thread::Builder::new()
        .name(format!("secpar-uhid-{id}"))
        .spawn(move || serve(reader, rumble))
        .ok()?;
    let pad = Pad { shared };
    pad.shared.input(&PadState::default());
    Some(Box::new(pad))
}

/// Answers the kernel until the device is destroyed (the descriptor then reads end-of-file or an
/// error once every other holder has let go).
fn serve(shared: Arc<Shared>, rumble: Rumble) {
    let mut buf = vec![0u8; EVENT_SIZE];
    loop {
        if Arc::strong_count(&shared) == 1 {
            return;
        }
        let mut pfd = libc::pollfd { fd: shared.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd; wakes at least every half second to notice the pad was dropped.
        if unsafe { libc::poll(&mut pfd, 1, 500) } <= 0 {
            continue;
        }
        // SAFETY: reading into a buffer of the length passed.
        let n = unsafe { libc::read(shared.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            return;
        }
        let kind = u32::from_ne_bytes(buf[0..4].try_into().unwrap());
        match kind {
            UHID_GET_REPORT => {
                let id = u32::from_ne_bytes(buf[4..8].try_into().unwrap());
                let rnum = buf[8];
                let mut reply = vec![0u8; 12];
                reply[0..4].copy_from_slice(&UHID_GET_REPORT_REPLY.to_ne_bytes());
                reply[4..8].copy_from_slice(&id.to_ne_bytes());
                match shared.feature(rnum) {
                    Some(data) => {
                        reply[10..12].copy_from_slice(&(data.len() as u16).to_ne_bytes());
                        reply.extend_from_slice(&data);
                    }
                    None => reply[8..10].copy_from_slice(&(libc::EIO as u16).to_ne_bytes()),
                }
                shared.write_event(&reply);
            }
            UHID_SET_REPORT => {
                let id = u32::from_ne_bytes(buf[4..8].try_into().unwrap());
                let mut reply = vec![0u8; 10];
                reply[0..4].copy_from_slice(&UHID_SET_REPORT_REPLY.to_ne_bytes());
                reply[4..8].copy_from_slice(&id.to_ne_bytes());
                shared.write_event(&reply);
            }
            UHID_OUTPUT => {
                // struct uhid_output_req { data[4096]; size; rtype }
                let size = u16::from_ne_bytes(buf[4 + 4096..4 + 4098].try_into().unwrap()) as usize;
                let data = &buf[4..4 + size.min(4096)];
                if let Some((large, small)) = output_rumble(shared.kind, data) {
                    rumble(large, small);
                }
            }
            _ => {}
        }
    }
}

/// Motor levels from a game's output report: (large, small).
fn output_rumble(kind: PadKind, data: &[u8]) -> Option<(u8, u8)> {
    match (kind, data.first()) {
        // DualShock 4 USB output 0x05: flags, 2 reserved, small (right) motor, large (left) motor.
        (PadKind::Ds4, Some(0x05)) if data.len() > 5 && data[1] & 0x01 != 0 => Some((data[5], data[4])),
        // DualSense USB output 0x02: valid flags, then right (small) and left (large) motors.
        (PadKind::DualSense, Some(0x02)) if data.len() > 4 && data[1] & 0x03 != 0 => Some((data[4], data[3])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_match_the_kernel_layout() {
        let s = PadState { btn: A | 0x0001 | 0x0008 | 0x0100 | 0x0400, lt: 200, rt: 0, lx: 32767, ly: 32767, rx: -32768, ry: 0 };
        let d = ds4_report(&s, 1);
        assert_eq!((d[1], d[2], d[3]), (255, 0, 0), "right, up, left");
        assert_eq!(d[5], 0x20 | 1, "cross and up-right");
        assert_eq!(d[6], 0x01 | 0x04, "L1 and L2");
        assert_eq!(d[7] & 3, 1, "PS");
        assert_eq!(d[8], 200);
        let p = dualsense_report(&s, 1);
        assert_eq!((p[1], p[2], p[5], p[8], p[9], p[10]), (255, 0, 200, 0x21, 0x05, 0x01));
        assert_eq!(hat(0), 8);
        assert_eq!(DS4_DESCRIPTOR.len(), 509);
        assert_eq!(DS5_DESCRIPTOR.len(), 275);
    }

    #[test]
    fn rumble_reads_both_motors() {
        assert_eq!(output_rumble(PadKind::Ds4, &[0x05, 0x01, 0, 0, 40, 200]), Some((200, 40)));
        assert_eq!(output_rumble(PadKind::DualSense, &[0x02, 0x03, 0, 40, 200]), Some((200, 40)));
        assert_eq!(output_rumble(PadKind::Ds4, &[0x05, 0x02, 0, 0, 40, 200]), None);
    }

    /// Needs write access to /dev/uhid and hid-playstation: the kernel binds the pad and an input
    /// device with its name appears. `cargo test uhid_pads_bind -- --ignored`.
    #[test]
    #[ignore]
    fn uhid_pads_bind() {
        for kind in [PadKind::Ds4, PadKind::DualSense] {
            let mut pad = plug(7, kind, Box::new(|_, _| {})).expect("uhid");
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut bound = false;
            while !bound && std::time::Instant::now() < end {
                assert!(pad.update(&PadState { btn: A, ..Default::default() }));
                bound = std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default().contains("(Secpar 7)");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert!(bound, "{kind:?}: no input device");
            drop(pad);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
}
