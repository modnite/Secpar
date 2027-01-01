//! Wire types for docs/protocol.md.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t")]
pub enum ClientMsg {
    #[serde(rename = "pair")]
    /// `pin` was used by version 1 clients; still accepted, ignored.
    Pair {
        otp: String,
        device: String,
        #[serde(default)]
        pin: String,
    },
    #[serde(rename = "hello")]
    Hello {
        v: u32,
        token: String,
        device: String,
    },
    /// A friend's first message: the signed grant from `POST /v1/requests/:id/claim`.
    #[serde(rename = "guest")]
    /// `device`: the name of the device the friend connects from (4.3.2 apps; older send none).
    /// `keep`: the app can come back to a stream whose control connection dropped. `back`: it comes
    /// back now, with the word its `welcome` gave it (the grant was used up by then).
    /// `pass`: instead of a grant, what `ways` gave it before, for while the account service is down.
    /// `seal`: not a friend yet, but the first bytes of a sealed connection (`secpar_network::seal`).
    Guest { grant: String, #[serde(default)] device: String, #[serde(default)] keep: bool, #[serde(default)] back: String, #[serde(default, skip_serializing_if = "String::is_empty")] seal: String, #[serde(default, skip_serializing_if = "String::is_empty")] pass: String },
    /// A device on the same network, with no account, asks to be trusted. The first one in the
    /// minutes after the host is set up is; after that the host or a trusted device says yes.
    #[serde(rename = "nearby")]
    Nearby { device: String },
    /// A trusted device's answer to `nearby.ask`.
    #[serde(rename = "nearby.answer")]
    NearbyAnswer { id: String, allow: bool },
    /// Asks for `ways` now and whenever they change.
    #[serde(rename = "ways.sub")]
    WaysSub,
    /// Asks this computer to introduce the sender to computer `pc`. Answered with `intro.room`.
    #[serde(rename = "intro.room")]
    IntroRoom { pc: String },
    /// Tells this computer to wait for the sender at computer `pc`: its addresses, certificate, and
    /// the room there (`intro.room`).
    #[serde(rename = "intro.wait")]
    IntroWait { pc: String, at: Vec<String>, fp: String, dev: String, key: String },
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "mouse.move")]
    MouseMove { dx: i32, dy: i32 },
    #[serde(rename = "mouse.button")]
    MouseButton { b: String, down: bool },
    #[serde(rename = "mouse.scroll")]
    MouseScroll {
        #[serde(default, deserialize_with = "null_as_default")]
        dy: i32,
        #[serde(default, deserialize_with = "null_as_default")]
        dx: i32,
    },
    #[serde(rename = "key")]
    /// `vk`: the key by name. `pos`: where it sits (set 1 scan code), sent when the client's layout
    /// isn't the US one, so that a Windows host reads it through its own layout.
    Key {
        vk: u32,
        down: bool,
        #[serde(default)]
        pos: Option<u8>,
    },
    #[serde(rename = "text")]
    Text { s: String },
    #[serde(rename = "pad")]
    Pad {
        id: u8,
        btn: u16,
        lt: u8,
        rt: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
    },
    #[serde(rename = "pad.off")]
    PadOff { id: u8 },
    /// What this connection's controllers appear as; sent only to hosts offering `pad.<kind>`.
    #[serde(rename = "pad.kind")]
    PadKind { kind: crate::pad::PadKind },
    #[serde(rename = "media.sub")]
    MediaSub { on: bool },
    #[serde(rename = "media.cmd")]
    MediaCmd {
        c: String,
        #[serde(default)]
        v: Option<u8>,
    },
    #[serde(rename = "clip.sub")]
    ClipSub { on: bool },
    #[serde(rename = "clip")]
    Clip { mime: String, data: String },
    #[serde(rename = "file.begin")]
    FileBegin {
        id: String,
        name: String,
        size: u64,
        /// The host folder to put it in (cap `fsedit`). Absent: the received-files folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
    },
    #[serde(rename = "file.end")]
    FileEnd { id: String, sha256: String },
    #[serde(rename = "file.accept")]
    FileAccept { id: String, offset: u64 },
    #[serde(rename = "file.reject")]
    FileReject { id: String },
    #[serde(rename = "power")]
    Power { a: String },
    #[serde(rename = "thumb.sub")]
    ThumbSub {
        on: bool,
        /// The client decodes WebP and wants the sharp preview (secpar-thumb). Absent: 320 px JPEG.
        #[serde(default)]
        hd: bool,
    },
    #[serde(rename = "net")]
    Net,
    #[serde(rename = "mouse.pos")]
    MousePos { x: f64, y: f64 },
    /// Only for hosts that list `pen`.
    #[serde(rename = "pen")]
    Pen(crate::pen::Pen),
    #[serde(rename = "stream.start")]
    StreamStart {
        #[serde(default, deserialize_with = "null_as_default")]
        w: u32,
        #[serde(default, deserialize_with = "null_as_default")]
        h: u32,
        #[serde(default, deserialize_with = "null_as_default")]
        fps: u32,
        codecs: Vec<String>,
        #[serde(rename = "maxKbps", default, deserialize_with = "null_as_default")]
        max_kbps: u32,
        #[serde(default, deserialize_with = "null_as_default")]
        audio: bool,
        /// The phone's PRS socket addresses (docs/remote-protocol.md).
        #[serde(default, deserialize_with = "null_as_default")]
        cands: Vec<String>,
        /// Windows device name of the display to stream; empty = the one set on the PC.
        #[serde(default, deserialize_with = "null_as_default")]
        display: String,
        /// "444": the client can show 4:4:4 packed into a double-height 4:2:0 frame.
        #[serde(default, deserialize_with = "null_as_default")]
        chroma: String,
        /// The client takes public addresses in a `stream.cand` later, so `stream.ready` waits for
        /// none.
        #[serde(rename = "lateCands", default, deserialize_with = "null_as_default")]
        late_cands: bool,
        /// Rather a smaller picture than fewer frames, when the host's encoder is too slow for both.
        #[serde(default, deserialize_with = "null_as_default")]
        smooth: bool,
    },
    /// Switch the running stream to another display (an id from `stream.displays`).
    #[serde(rename = "stream.display")]
    StreamDisplay { id: String },
    /// Resize the running stream (0×0 = the display's native size), without restarting it.
    #[serde(rename = "stream.size")]
    StreamSize { w: u32, h: u32 },
    /// Change the running stream's frame rate, bitrate cap and colour without restarting it (cap
    /// `liverate`). Answered with a `stream.ready` of the same session that says what it is now.
    #[serde(rename = "stream.rate")]
    StreamRate {
        fps: u32,
        #[serde(rename = "maxKbps")]
        max_kbps: u32,
        /// As in `stream.start`.
        #[serde(default, deserialize_with = "null_as_default")]
        chroma: String,
        #[serde(default, deserialize_with = "null_as_default")]
        smooth: bool,
    },
    #[serde(rename = "stream.stop")]
    StreamStop,
    /// Another address of the client's stream socket: its relayed one, or with `public` the one
    /// its router gives it (hosts that list `latecand`).
    #[serde(rename = "stream.cand")]
    StreamCand {
        c: String,
        #[serde(default, deserialize_with = "null_as_default")]
        public: bool,
    },
    /// Type the PIN/password on the lock screen (cap `unlock`).
    #[serde(rename = "unlock")]
    Unlock { secret: String },
    /// Stop a transfer and drop its partial file.
    #[serde(rename = "file.cancel")]
    FileCancel { id: String },
    /// List a folder on the PC ("" = drives and known folders) (cap `fsbrowse`).
    #[serde(rename = "fs.list")]
    FsList {
        #[serde(default)]
        path: String,
    },
    /// Download a file or folder from the PC: answered with `file.offer`s.
    #[serde(rename = "fs.get")]
    FsGet { path: String, #[serde(default, skip_serializing_if = "Option::is_none")] batch: Option<u64> },
    /// Start sending one of this client's devices (`mic`, `cam`) to the host (caps of the same names).
    /// `h`: the camera's height, 1080 with cap `cam1080`; without it 720.
    #[serde(rename = "dev.start")]
    DevStart { kind: String, #[serde(default, skip_serializing_if = "Option::is_none")] h: Option<u32> },
    /// Stop sending it; the host removes its virtual device.
    #[serde(rename = "dev.stop")]
    DevStop { kind: String },
    /// Make the folder `name` in `path` (cap `fsedit`). Answered with `fs.done` or an `error`.
    #[serde(rename = "fs.mkdir")]
    FsMkdir { path: String, name: String },
    /// Give `path` the name `name` in the same folder (cap `fsedit`).
    #[serde(rename = "fs.rename")]
    FsRename { path: String, name: String },
    /// Move every path into the folder `to` (cap `fsedit`).
    #[serde(rename = "fs.move")]
    FsMove { paths: Vec<String>, to: String },
    /// Delete every path for good (cap `fsedit`). The client asks the person first.
    #[serde(rename = "fs.delete")]
    FsDelete { paths: Vec<String> },
}

/// The phone may send `null` for optional fields; treat it like an absent field.
fn null_as_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// 0..1, with NaN as 0.
fn unit(v: f64) -> f64 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(0.0, 1.0)
    }
}

impl ClientMsg {
    /// Clamps values the protocol bounds: mouse moves to ±2000, text to 1000 chars.
    pub fn sanitize(self) -> Self {
        match self {
            ClientMsg::MouseMove { dx, dy } => ClientMsg::MouseMove {
                dx: dx.clamp(-2000, 2000),
                dy: dy.clamp(-2000, 2000),
            },
            ClientMsg::Text { s } => ClientMsg::Text {
                s: s.chars().take(1000).collect(),
            },
            ClientMsg::MousePos { x, y } => ClientMsg::MousePos {
                x: unit(x),
                y: unit(y),
            },
            ClientMsg::Pen(pen) => ClientMsg::Pen(pen.sanitize()),
            m => m,
        }
    }

    /// The protocol `t` of this message, for `error.of` / `ok.of`.
    pub fn t(&self) -> &'static str {
        match self {
            ClientMsg::Pair { .. } => "pair",
            ClientMsg::Hello { .. } => "hello",
            ClientMsg::Guest { .. } => "guest",
            ClientMsg::Nearby { .. } => "nearby",
            ClientMsg::NearbyAnswer { .. } => "nearby.answer",
            ClientMsg::WaysSub => "ways.sub",
            ClientMsg::IntroRoom { .. } => "intro.room",
            ClientMsg::IntroWait { .. } => "intro.wait",
            ClientMsg::Ping => "ping",
            ClientMsg::MouseMove { .. } => "mouse.move",
            ClientMsg::MouseButton { .. } => "mouse.button",
            ClientMsg::MouseScroll { .. } => "mouse.scroll",
            ClientMsg::Key { .. } => "key",
            ClientMsg::Text { .. } => "text",
            ClientMsg::Pad { .. } => "pad",
            ClientMsg::PadOff { .. } => "pad.off",
            ClientMsg::PadKind { .. } => "pad.kind",
            ClientMsg::MediaSub { .. } => "media.sub",
            ClientMsg::MediaCmd { .. } => "media.cmd",
            ClientMsg::ClipSub { .. } => "clip.sub",
            ClientMsg::Clip { .. } => "clip",
            ClientMsg::FileBegin { .. } => "file.begin",
            ClientMsg::FileEnd { .. } => "file.end",
            ClientMsg::FileAccept { .. } => "file.accept",
            ClientMsg::FileReject { .. } => "file.reject",
            ClientMsg::Power { .. } => "power",
            ClientMsg::ThumbSub { .. } => "thumb.sub",
            ClientMsg::Net => "net",
            ClientMsg::MousePos { .. } => "mouse.pos",
            ClientMsg::Pen(_) => "pen",
            ClientMsg::StreamStart { .. } => "stream.start",
            ClientMsg::StreamDisplay { .. } => "stream.display",
            ClientMsg::StreamSize { .. } => "stream.size",
            ClientMsg::StreamRate { .. } => "stream.rate",
            ClientMsg::StreamStop => "stream.stop",
            ClientMsg::StreamCand { .. } => "stream.cand",
            ClientMsg::Unlock { .. } => "unlock",
            ClientMsg::FileCancel { .. } => "file.cancel",
            ClientMsg::FsList { .. } => "fs.list",
            ClientMsg::FsGet { .. } => "fs.get",
            ClientMsg::DevStart { .. } => "dev.start",
            ClientMsg::DevStop { .. } => "dev.stop",
            ClientMsg::FsMkdir { .. } => "fs.mkdir",
            ClientMsg::FsRename { .. } => "fs.rename",
            ClientMsg::FsMove { .. } => "fs.move",
            ClientMsg::FsDelete { .. } => "fs.delete",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PcInfo {
    pub id: String,
    pub name: String,
    pub user: String,
    pub macs: Vec<String>,
    pub os: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "t")]
pub enum ServerMsg {
    #[serde(rename = "paired")]
    Paired { token: String, pc: PcInfo },
    #[serde(rename = "welcome")]
    Welcome {
        v: u32,
        pc: PcInfo,
        caps: Vec<String>,
        locked: bool,
        /// A friend's app says this to come back after a dropped connection (see `guest`).
        #[serde(skip_serializing_if = "Option::is_none")]
        back: Option<String>,
    },
    #[serde(rename = "pong")]
    Pong,
    /// Where this computer can be reached without help, `ip:port`, best first. `pass`: to a friend,
    /// for coming back while the account service is down.
    #[serde(rename = "ways")]
    Ways { at: Vec<String>, #[serde(skip_serializing_if = "Option::is_none")] pass: Option<String> },
    /// The room where this computer introduces the asking device to `pc`: who the device is here,
    /// and the room's key.
    #[serde(rename = "intro.room")]
    IntroRoom { pc: String, dev: String, key: String },
    /// To a `nearby` device: the host is asking whether to let it in.
    #[serde(rename = "nearby.waiting")]
    NearbyWaiting,
    /// To trusted devices: a device nearby asks to be let in. Answer with `nearby.answer`.
    #[serde(rename = "nearby.ask")]
    NearbyAsk { id: String, device: String },
    /// The ask was answered (here or elsewhere) or ran out: take the prompt away.
    #[serde(rename = "nearby.done")]
    NearbyDone { id: String },
    /// A friend's keyboard, mouse or microphone changed while connected (the owner changed it in
    /// Friends): what was turned off and on ("keyboard", "mouse", "mic", "cam"). `by` is the owner's
    /// username, empty when unknown. Old clients ignore it.
    #[serde(rename = "access")]
    Access { off: Vec<String>, on: Vec<String>, by: String },
    #[serde(rename = "error")]
    Error {
        code: String,
        msg: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        of: Option<String>,
    },
    #[serde(rename = "rumble")]
    Rumble { id: u8, lo: u8, hi: u8 },
    #[serde(rename = "media")]
    Media {
        title: String,
        artist: String,
        app: String,
        playing: bool,
        vol: u8,
        muted: bool,
    },
    #[serde(rename = "clip")]
    Clip { mime: String, data: String },
    #[serde(rename = "file.ready")]
    FileReady { id: String, offset: u64 },
    #[serde(rename = "file.done")]
    FileDone { id: String, path: String },
    #[serde(rename = "file.error")]
    FileError { id: String, code: String },
    #[serde(rename = "file.offer")]
    FileOffer { id: String, name: String, size: u64, #[serde(default, skip_serializing_if = "Option::is_none")] batch: Option<u64> },
    #[serde(rename = "file.end")]
    FileEnd { id: String, sha256: String },
    #[serde(rename = "ok")]
    Ok { of: String },
    #[serde(rename = "status")]
    Status { streaming: bool, to: String },
    #[serde(rename = "stream.ready")]
    StreamReady {
        /// "444" when frames carry 4:4:4 packed (twice `h` tall); absent for plain 4:2:0.
        #[serde(skip_serializing_if = "Option::is_none")]
        chroma: Option<String>,
        /// Why full colour is off when the client asked for it: "bitrate", "encoder" or "size".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        colour: Option<String>,
        /// What holds the picture back: "slow" (the encoder can't keep up with the frame rate asked
        /// for) or "software" (no graphics chip encodes; the processor does).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encoder: Option<String>,
        codec: String,
        w: u32,
        h: u32,
        fps: u32,
        port: u16,
        session: u32,
        key: String,
        cands: Vec<String>,
    },
    #[serde(rename = "stream.error")]
    StreamError { code: String, msg: String },
    /// The PC's displays and the one being streamed (after `stream.ready` and on every switch).
    #[serde(rename = "stream.displays")]
    StreamDisplays {
        list: Vec<crate::Display>,
        current: String,
    },
    /// `name`: the CSS name of the standard cursor it is (`text`, `pointer`, `ew-resize`…), so a
    /// client can show its own system's cursor instead; absent for an app's own cursor.
    #[serde(rename = "cursor.shape")]
    CursorShape {
        png: String,
        hx: i32,
        hy: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// The host's TURN relayed address, once it relays too (docs/remote-protocol.md). With
    /// `public`: an address its router gives the stream, for a client that said `lateCands`. It
    /// names its stream, because it can arrive before that stream's `stream.ready`.
    #[serde(rename = "stream.cand")]
    StreamCand {
        c: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        public: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<u32>,
        /// With the relayed address: the community relays near this host and their round trips in
        /// ms, so the client can add its own and find the shortest way.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relays: Vec<(String, u16)>,
    },
    #[serde(rename = "net")]
    Net {
        lan: Vec<String>,
        public: Option<String>,
        anywhere: bool,
        upnp: bool,
    },
    /// How to reach this PC through the rendezvous Worker (docs/remote-protocol.md).
    #[serde(rename = "remote")]
    Remote {
        url: String,
        dev: String,
        ticket: String,
    },
    #[serde(rename = "unlock.result")]
    UnlockResult { ok: bool },
    /// The PC was locked or unlocked (also sent when the sign-in screen shows).
    #[serde(rename = "lock")]
    Lock { locked: bool },
    #[serde(rename = "fs.list")]
    FsList { path: String, entries: Vec<FsEntry> },
    /// The host's virtual device for `kind` exists: the client may send it now.
    /// `h`: the height the camera was made with, when it is not 720.
    #[serde(rename = "dev.ready")]
    DevReady { kind: String, #[serde(default, skip_serializing_if = "Option::is_none")] h: Option<u32> },
    /// A picture was lost that the next ones need: the client's camera sends a full one.
    #[serde(rename = "dev.key")]
    DevKey { kind: String },
    /// The device stopped or was refused (`code`: off_on_host, not_allowed, no_device, ended).
    #[serde(rename = "dev.stop")]
    DevStop { kind: String, code: String, msg: String },
    /// An `fs.mkdir`, `fs.rename`, `fs.move` or `fs.delete` worked; `path` is the folder to list again.
    #[serde(rename = "fs.done")]
    FsDone { of: String, path: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FsEntry {
    pub name: String,
    /// Full path to pass back in `fs.list` / `fs.get`.
    pub path: String,
    pub dir: bool,
    pub size: u64,
    /// Unix seconds.
    pub mtime: u64,
}

impl ServerMsg {
    pub fn error(code: &str, msg: &str, of: Option<&str>) -> Self {
        ServerMsg::Error {
            code: code.into(),
            msg: msg.into(),
            of: of.map(Into::into),
        }
    }

    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("ServerMsg serializes")
    }
}

#[derive(Debug, PartialEq)]
pub enum Binary {
    FileChunk {
        id: [u8; 16],
        offset: u64,
        data: Vec<u8>,
    },
    Thumb(Vec<u8>),
}

/// `[0x01][16-byte uuid][u64 BE offset][data]` or `[0x02][JPEG]`.
pub fn parse_binary(b: &[u8]) -> Option<Binary> {
    match b.first()? {
        1 if b.len() >= 25 => Some(Binary::FileChunk {
            id: b[1..17].try_into().ok()?,
            offset: u64::from_be_bytes(b[17..25].try_into().ok()?),
            data: b[25..].to_vec(),
        }),
        2 => Some(Binary::Thumb(b[1..].to_vec())),
        _ => None,
    }
}

pub fn chunk_frame(id: &[u8; 16], offset: u64, data: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(25 + data.len());
    f.push(1);
    f.extend_from_slice(id);
    f.extend_from_slice(&offset.to_be_bytes());
    f.extend_from_slice(data);
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> ClientMsg {
        serde_json::from_str(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn client_examples_parse() {
        assert_eq!(
            c(r#"{"t":"pair","otp":"abc","device":"Pixel 8","pin":"4821"}"#),
            ClientMsg::Pair {
                otp: "abc".into(),
                device: "Pixel 8".into(),
                pin: "4821".into()
            }
        );
        assert_eq!(
            c(r#"{"t":"hello","v":1,"token":"tok","device":"Pixel 8"}"#),
            ClientMsg::Hello {
                v: 1,
                token: "tok".into(),
                device: "Pixel 8".into()
            }
        );
        assert_eq!(c(r#"{"t":"ping"}"#), ClientMsg::Ping);
        assert_eq!(
            c(r#"{"t":"mouse.move","dx":-3,"dy":12}"#),
            ClientMsg::MouseMove { dx: -3, dy: 12 }
        );
        assert_eq!(
            c(r#"{"t":"mouse.button","b":"left","down":true}"#),
            ClientMsg::MouseButton {
                b: "left".into(),
                down: true
            }
        );
        assert_eq!(
            c(r#"{"t":"mouse.scroll","dy":120,"dx":0}"#),
            ClientMsg::MouseScroll { dy: 120, dx: 0 }
        );
        assert_eq!(
            c(r#"{"t":"key","vk":91,"down":true}"#),
            ClientMsg::Key { vk: 91, down: true, pos: None }
        );
        assert_eq!(
            c(r#"{"t":"text","s":"héllo"}"#),
            ClientMsg::Text { s: "héllo".into() }
        );
        assert_eq!(
            c(
                r#"{"t":"pad","id":0,"btn":4096,"lt":0,"rt":255,"lx":0,"ly":-32768,"rx":1200,"ry":0}"#
            ),
            ClientMsg::Pad {
                id: 0,
                btn: 4096,
                lt: 0,
                rt: 255,
                lx: 0,
                ly: -32768,
                rx: 1200,
                ry: 0
            }
        );
        assert_eq!(c(r#"{"t":"pad.off","id":0}"#), ClientMsg::PadOff { id: 0 });
        assert_eq!(c(r#"{"t":"pad.kind","kind":"dualsense"}"#), ClientMsg::PadKind { kind: crate::pad::PadKind::DualSense });
        assert_eq!(
            c(r#"{"t":"media.sub","on":true}"#),
            ClientMsg::MediaSub { on: true }
        );
        assert_eq!(
            c(r#"{"t":"media.cmd","c":"play_pause"}"#),
            ClientMsg::MediaCmd {
                c: "play_pause".into(),
                v: None
            }
        );
        assert_eq!(
            c(r#"{"t":"media.cmd","c":"vol_set","v":40}"#),
            ClientMsg::MediaCmd {
                c: "vol_set".into(),
                v: Some(40)
            }
        );
        assert_eq!(
            c(r#"{"t":"clip.sub","on":true}"#),
            ClientMsg::ClipSub { on: true }
        );
        assert_eq!(
            c(r#"{"t":"clip","mime":"text/plain","data":"x"}"#),
            ClientMsg::Clip {
                mime: "text/plain".into(),
                data: "x".into()
            }
        );
        assert_eq!(
            c(r#"{"t":"file.begin","id":"u","name":"photo.jpg","size":123456}"#),
            ClientMsg::FileBegin {
                id: "u".into(),
                name: "photo.jpg".into(),
                size: 123456,
                dir: None
            }
        );
        assert_eq!(
            c(r#"{"t":"file.end","id":"u","sha256":"ab"}"#),
            ClientMsg::FileEnd {
                id: "u".into(),
                sha256: "ab".into()
            }
        );
        assert_eq!(
            c(r#"{"t":"file.accept","id":"u","offset":5}"#),
            ClientMsg::FileAccept {
                id: "u".into(),
                offset: 5
            }
        );
        assert_eq!(
            c(r#"{"t":"file.reject","id":"u"}"#),
            ClientMsg::FileReject { id: "u".into() }
        );
        assert_eq!(
            c(r#"{"t":"power","a":"lock"}"#),
            ClientMsg::Power { a: "lock".into() }
        );
        assert_eq!(
            c(r#"{"t":"thumb.sub","on":true}"#),
            ClientMsg::ThumbSub { on: true, hd: false }
        );
        assert_eq!(
            c(r#"{"t":"thumb.sub","on":true,"hd":true}"#),
            ClientMsg::ThumbSub { on: true, hd: true }
        );
        assert_eq!(c(r#"{"t":"net"}"#), ClientMsg::Net);
    }

    fn s(m: &ServerMsg) -> serde_json::Value {
        serde_json::to_value(m).unwrap()
    }


    #[test]
    fn access_change_serializes() {
        use serde_json::json;
        assert_eq!(
            s(&ServerMsg::Access { off: vec!["keyboard".into(), "mouse".into()], on: vec![], by: "sam".into() }),
            json!({"t":"access","off":["keyboard","mouse"],"on":[],"by":"sam"})
        );
    }

    #[test]
    fn server_examples_serialize() {
        use serde_json::json;
        let pc = PcInfo {
            id: "id".into(),
            name: "DESKTOP-ABC".into(),
            user: "Sadik".into(),
            macs: vec!["AA:BB:CC:DD:EE:FF".into()],
            os: "Windows 11 Pro 26300".into(),
        };
        assert_eq!(
            s(&ServerMsg::Paired {
                token: "t".into(),
                pc: pc.clone()
            }),
            json!({"t":"paired","token":"t","pc":{"id":"id","name":"DESKTOP-ABC","user":"Sadik","macs":["AA:BB:CC:DD:EE:FF"],"os":"Windows 11 Pro 26300"}})
        );
        assert_eq!(
            s(&ServerMsg::Welcome {
                v: 1,
                pc,
                caps: vec!["input".into()],
                locked: false,
                back: None,
            })["caps"],
            json!(["input"])
        );
        assert_eq!(s(&ServerMsg::Pong), json!({"t":"pong"}));
        assert_eq!(
            s(&ServerMsg::error("bad_otp", "x", None)),
            json!({"t":"error","code":"bad_otp","msg":"x"})
        );
        assert_eq!(
            s(&ServerMsg::error("bad_request", "x", Some("power"))),
            json!({"t":"error","code":"bad_request","msg":"x","of":"power"})
        );
        assert_eq!(
            s(&ServerMsg::Rumble {
                id: 0,
                lo: 1,
                hi: 2
            }),
            json!({"t":"rumble","id":0,"lo":1,"hi":2})
        );
        assert_eq!(
            s(&ServerMsg::Media {
                title: "a".into(),
                artist: "".into(),
                app: "Spotify".into(),
                playing: true,
                vol: 45,
                muted: false
            }),
            json!({"t":"media","title":"a","artist":"","app":"Spotify","playing":true,"vol":45,"muted":false})
        );
        assert_eq!(
            s(&ServerMsg::Clip {
                mime: "text/plain".into(),
                data: "x".into()
            })["t"],
            "clip"
        );
        assert_eq!(
            s(&ServerMsg::FileReady {
                id: "u".into(),
                offset: 0
            }),
            json!({"t":"file.ready","id":"u","offset":0})
        );
        assert_eq!(
            s(&ServerMsg::FileDone {
                id: "u".into(),
                path: "p".into()
            }),
            json!({"t":"file.done","id":"u","path":"p"})
        );
        assert_eq!(
            s(&ServerMsg::FileError {
                id: "u".into(),
                code: "denied".into()
            }),
            json!({"t":"file.error","id":"u","code":"denied"})
        );
        assert_eq!(
            s(&ServerMsg::FileOffer {
                id: "u".into(),
                name: "n".into(),
                batch: None,
                size: 1
            }),
            json!({"t":"file.offer","id":"u","name":"n","size":1})
        );
        assert_eq!(
            s(&ServerMsg::FileEnd {
                id: "u".into(),
                sha256: "ab".into()
            }),
            json!({"t":"file.end","id":"u","sha256":"ab"})
        );
        assert_eq!(
            s(&ServerMsg::Ok { of: "power".into() }),
            json!({"t":"ok","of":"power"})
        );
        assert_eq!(
            s(&ServerMsg::Status {
                streaming: true,
                to: "Pixel 8".into()
            }),
            json!({"t":"status","streaming":true,"to":"Pixel 8"})
        );
        assert_eq!(
            s(&ServerMsg::Net {
                lan: vec!["192.168.0.126".into()],
                public: None,
                anywhere: true,
                upnp: true
            }),
            json!({"t":"net","lan":["192.168.0.126"],"public":null,"anywhere":true,"upnp":true})
        );
    }

    #[test]
    fn unknown_type_is_error_and_unknown_fields_ignored() {
        assert!(serde_json::from_str::<ClientMsg>(r#"{"t":"teleport"}"#).is_err());
        assert!(serde_json::from_str::<ClientMsg>(r#"{"x":1}"#).is_err());
        assert_eq!(c(r#"{"t":"ping","extra":[1,2]}"#), ClientMsg::Ping);
        assert_eq!(
            c(r#"{"t":"key","vk":13,"down":false,"rep":3}"#),
            ClientMsg::Key {
                vk: 13,
                down: false,
                pos: None,
            }
        );
    }

    #[test]
    fn null_optional_fields_are_absent() {
        assert_eq!(
            c(r#"{"t":"mouse.scroll","dy":120,"dx":null}"#),
            ClientMsg::MouseScroll { dy: 120, dx: 0 }
        );
        assert_eq!(
            c(r#"{"t":"mouse.scroll","dx":-5}"#),
            ClientMsg::MouseScroll { dy: 0, dx: -5 }
        );
        assert_eq!(
            c(r#"{"t":"media.cmd","c":"mute","v":null}"#),
            ClientMsg::MediaCmd {
                c: "mute".into(),
                v: None
            }
        );
    }

    #[test]
    fn stream_messages() {
        assert_eq!(
            c(
                r#"{"t":"stream.start","w":1920,"h":1080,"fps":60,"codecs":["hevc","h264"],"maxKbps":40000,"audio":true}"#
            ),
            ClientMsg::StreamStart {
                w: 1920,
                h: 1080,
                fps: 60,
                codecs: vec!["hevc".into(), "h264".into()],
                max_kbps: 40000,
                audio: true,
                cands: vec![],
                display: String::new(),
                chroma: String::new(),
                late_cands: false,
                smooth: false,
            }
        );
        assert_eq!(
            c(
                r#"{"t":"stream.start","codecs":["h264"],"cands":["192.168.0.5:40000","198.51.100.2:6000"]}"#
            ),
            ClientMsg::StreamStart {
                w: 0,
                h: 0,
                fps: 0,
                codecs: vec!["h264".into()],
                max_kbps: 0,
                audio: false,
                cands: vec!["192.168.0.5:40000".into(), "198.51.100.2:6000".into()],
                display: String::new(),
                chroma: String::new(),
                late_cands: false,
                smooth: false,
            }
        );
        assert_eq!(
            c(r#"{"t":"stream.cand","c":"203.0.113.9:3478"}"#),
            ClientMsg::StreamCand {
                c: "203.0.113.9:3478".into(),
                public: false,
            }
        );
        assert_eq!(
            s(&ServerMsg::Remote {
                url: "wss://w".into(),
                dev: "d".into(),
                ticket: "t".into()
            }),
            serde_json::json!({"t":"remote","url":"wss://w","dev":"d","ticket":"t"})
        );
        assert_eq!(c(r#"{"t":"stream.stop"}"#), ClientMsg::StreamStop);
        assert_eq!(c(r#"{"t":"stream.size","w":1280,"h":720}"#), ClientMsg::StreamSize { w: 1280, h: 720 });
        assert_eq!(
            c(r#"{"t":"stream.rate","fps":120,"maxKbps":30000,"chroma":"444"}"#),
            ClientMsg::StreamRate { fps: 120, max_kbps: 30000, chroma: "444".into(), smooth: false }
        );
        assert!(matches!(c(r#"{"t":"stream.rate","fps":60,"maxKbps":8000,"smooth":true}"#), ClientMsg::StreamRate { smooth: true, .. }));
        assert_eq!(c(r#"{"t":"stream.rate","fps":60,"maxKbps":8000}"#), ClientMsg::StreamRate { fps: 60, max_kbps: 8000, chroma: "".into(), smooth: false });
        assert_eq!(
            c(r#"{"t":"stream.display","id":"\\\\.\\DISPLAY2"}"#),
            ClientMsg::StreamDisplay {
                id: r"\\.\DISPLAY2".into()
            }
        );
        assert!(
            matches!(c(r#"{"t":"stream.start","codecs":[],"display":"x"}"#), ClientMsg::StreamStart { display, .. } if display == "x")
        );
        let d = crate::Display {
            id: "a".into(),
            name: "Display 1".into(),
            primary: true,
            rect: [0, 0, 1, 1],
        };
        assert_eq!(
            s(&ServerMsg::StreamDisplays {
                list: vec![d],
                current: "a".into()
            }),
            serde_json::json!({"t":"stream.displays","list":[{"id":"a","name":"Display 1","primary":true}],"current":"a"})
        );
        assert_eq!(
            c(r#"{"t":"mouse.pos","x":1.5,"y":0.25}"#).sanitize(),
            ClientMsg::MousePos { x: 1.0, y: 0.25 }
        );
        assert_eq!(
            s(&ServerMsg::StreamReady {
                encoder: None,
                chroma: None,
                colour: None,
                codec: "hevc".into(),
                w: 1920,
                h: 1080,
                fps: 60,
                port: 51234,
                session: 3735928559,
                key: "k".into(),
                cands: vec!["192.168.0.126:51234".into()]
            }),
            serde_json::json!({"t":"stream.ready","codec":"hevc","w":1920,"h":1080,"fps":60,"port":51234,"session":3735928559u32,"key":"k","cands":["192.168.0.126:51234"]})
        );
        assert_eq!(
            s(&ServerMsg::StreamError {
                code: "busy".into(),
                msg: "m".into()
            }),
            serde_json::json!({"t":"stream.error","code":"busy","msg":"m"})
        );
        assert_eq!(
            s(&ServerMsg::CursorShape {
                png: "p".into(),
                hx: 1,
                hy: 2,
                name: None
            }),
            serde_json::json!({"t":"cursor.shape","png":"p","hx":1,"hy":2})
        );
        assert_eq!(
            s(&ServerMsg::CursorShape {
                png: "p".into(),
                hx: 1,
                hy: 2,
                name: Some("text".into())
            }),
            serde_json::json!({"t":"cursor.shape","png":"p","hx":1,"hy":2,"name":"text"})
        );
    }

    #[test]
    fn binary_chunk_round_trip() {
        let id = [7u8; 16];
        let frame = chunk_frame(&id, 0x0102_0304_0506_0708, b"hello");
        assert_eq!(frame[0], 1);
        assert_eq!(frame.len(), 25 + 5);
        assert_eq!(
            parse_binary(&frame),
            Some(Binary::FileChunk {
                id,
                offset: 0x0102_0304_0506_0708,
                data: b"hello".to_vec()
            })
        );
        assert_eq!(
            parse_binary(&[2, 0xFF, 0xD8]),
            Some(Binary::Thumb(vec![0xFF, 0xD8]))
        );
    }

    #[test]
    fn short_or_unknown_binary_is_none() {
        assert_eq!(parse_binary(&[1; 24]), None);
        assert_eq!(parse_binary(&[]), None);
        assert_eq!(parse_binary(&[9, 1, 2]), None);
        assert_eq!(
            parse_binary(&[1; 25]),
            Some(Binary::FileChunk {
                id: [1; 16],
                offset: 0x0101_0101_0101_0101,
                data: vec![]
            })
        );
    }

    #[test]
    fn sanitize_clamps_mouse_and_text() {
        assert_eq!(
            ClientMsg::MouseMove {
                dx: 5000,
                dy: -9000
            }
            .sanitize(),
            ClientMsg::MouseMove {
                dx: 2000,
                dy: -2000
            }
        );
        assert_eq!(
            ClientMsg::MouseMove { dx: -3, dy: 12 }.sanitize(),
            ClientMsg::MouseMove { dx: -3, dy: 12 }
        );
        let long: String = "é".repeat(1500);
        match (ClientMsg::Text { s: long }).sanitize() {
            ClientMsg::Text { s } => assert_eq!(s.chars().count(), 1000),
            m => panic!("{m:?}"),
        }
    }
}
