//! The screen's PipeWire stream, taken by us instead of `pipewiresrc` when the portal sends the pointer
//! apart from the picture (`CursorMode::Metadata`). `pipewiresrc` throws the cursor metadata away
//! (pipewire#120), so it can't tell where the pointer is or what it looks like. Here every buffer's
//! cursor metadata goes to a `Hub`, and its pixels are copied into an `appsrc` for the same encoder
//! chain `pipewiresrc` feeds.
//!
//! System-memory frames are copied. When the graphics card converts them (`convert`) the desktop's
//! own buffers are asked for instead and passed on as DMA-BUFs. Each goes back to the desktop when
//! the last picture made from it is done.
use crate::convert::Layout;
use gstreamer as gst;
use gstreamer_app::AppSrc;
use pipewire as pw;
use pw::spa;
use spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle};
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The pointer's picture as the compositor drew it, RGBA.
#[derive(Debug)]
pub struct Shape {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub hx: i32,
    pub hy: i32,
    /// The standard pointer it is, from this desktop's cursor theme (`xcursor`).
    pub name: Option<&'static str>,
}
impl Shape {
    fn same_picture(&self, other: &Shape) -> bool {
        (self.width, self.height, self.hx, self.hy) == (other.width, other.height, other.hx, other.hy) && self.rgba == other.rgba
    }
}

/// What a `Hub` tells its listeners.
#[derive(Clone, Debug)]
pub enum Pointer {
    /// The hot spot in frame pixels of a `frame`-sized picture; `visible` is false off this screen.
    At { x: i32, y: i32, visible: bool, frame: (u32, u32) },
    Shape(Arc<Shape>),
}

type Listener = Box<dyn Fn(&Pointer) + Send + Sync>;

/// The pointer of one portal session: every PipeWire stream of it reports here, streams listen.
#[derive(Default)]
pub struct Hub {
    listeners: Mutex<Vec<(u64, Listener)>>,
    next: AtomicU64,
    shape: Mutex<Option<Arc<Shape>>>,
    at: Mutex<Option<Pointer>>,
    /// Set once the compositor has sent cursor metadata: positions then come from it, not from the input we send.
    live: AtomicBool,
    frame: AtomicU64,
}

impl Hub {
    pub fn live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }
    /// The last position, sent again now and then: cursor packets can be lost.
    pub fn at(&self) -> Option<Pointer> {
        self.at.lock().unwrap().clone()
    }
    /// The size of the frames positions and shapes are measured in.
    pub fn frame(&self) -> (u32, u32) {
        let f = self.frame.load(Ordering::Relaxed);
        ((f >> 32) as u32, f as u32)
    }
    /// The last shape, for a viewer that joins later.
    pub fn shape(&self) -> Option<Arc<Shape>> {
        self.shape.lock().unwrap().clone()
    }
    pub fn listen(&self, f: impl Fn(&Pointer) + Send + Sync + 'static) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.listeners.lock().unwrap().push((id, Box::new(f)));
        id
    }
    pub fn unlisten(&self, id: u64) {
        self.listeners.lock().unwrap().retain(|(i, _)| *i != id);
    }
    fn tell(&self, p: Pointer) {
        for (_, f) in self.listeners.lock().unwrap().iter() {
            f(&p);
        }
    }
    pub(crate) fn report(&self, at: Option<(i32, i32)>, shape: Option<Shape>, frame: (u32, u32)) {
        self.live.store(true, Ordering::Relaxed);
        self.frame.store((frame.0 as u64) << 32 | frame.1 as u64, Ordering::Relaxed);
        if let Some(shape) = shape {
            let mut last = self.shape.lock().unwrap();
            if !last.as_deref().is_some_and(|l| l.same_picture(&shape)) {
                let mut shape = shape;
                shape.name = crate::xcursor::Outline::rgba(shape.width as usize, shape.height as usize, &shape.rgba, (shape.hx, shape.hy))
                    .and_then(|o| crate::xcursor::name_of(&o));
                let shape = Arc::new(shape);
                *last = Some(shape.clone());
                drop(last);
                self.tell(Pointer::Shape(shape));
            }
        }
        let p = match at {
            Some((x, y)) => Pointer::At { x, y, visible: true, frame },
            None => Pointer::At { x: 0, y: 0, visible: false, frame },
        };
        let mut last = self.at.lock().unwrap();
        let same = matches!((&*last, &p), (Some(Pointer::At { x: a, y: b, visible: v, .. }), Pointer::At { x, y, visible, .. }) if (a, b, v) == (x, y, visible));
        if !same {
            *last = Some(p.clone());
            drop(last);
            self.tell(p);
        }
    }
}

/// A running PipeWire stream feeding an `appsrc`. Dropping it stops the stream.
pub struct PwScreen {
    quit: Option<pw::channel::Sender<()>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for PwScreen {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(q) = self.quit.take() {
            let _ = q.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The `appsrc` a capture chain starts with when it takes frames from a `PwScreen`.
pub const SOURCE: &str = "appsrc name=screen is-live=true format=time do-timestamp=true max-buffers=2 block=false";

/// Frames keep coming at least every `keepalive` while the screen is still, like `pipewiresrc keepalive-time`.
/// With `layouts`, only DMA-BUFs in one of those are taken. `fd` is a PipeWire connection for this stream alone (`Portal::open_remote`).
pub fn start(fd: OwnedFd, node: u32, src: AppSrc, keepalive: Duration, hub: Arc<Hub>, layouts: Vec<Layout>) -> Result<PwScreen, String> {
    crate::xcursor::warm();
    let stop = Arc::new(AtomicBool::new(false));
    let last: Arc<Mutex<Option<(gst::Buffer, Instant)>>> = Arc::default();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<pw::channel::Sender<()>, String>>();
    let (thread_src, thread_last, thread_stop) = (src.clone(), last.clone(), stop.clone());
    let thread = std::thread::Builder::new()
        .name("secpar-pipewire".into())
        .spawn(move || {
            if let Err(e) = run(fd, node, thread_src, thread_last, hub, layouts, &ready_tx) {
                let _ = ready_tx.send(Err(e));
            }
            thread_stop.store(true, Ordering::Relaxed);
        })
        .map_err(|e| e.to_string())?;
    let quit = match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(q)) => q,
        Ok(Err(e)) => {
            let _ = thread.join();
            return Err(e);
        }
        Err(_) => return Err("pipewire: the stream did not connect".into()),
    };
    let keep_stop = stop.clone();
    std::thread::Builder::new()
        .name("secpar-keepalive".into())
        .spawn(move || {
            while !keep_stop.load(Ordering::Relaxed) {
                std::thread::sleep(keepalive / 2);
                let mut last = last.lock().unwrap();
                if let Some((buffer, at)) = last.as_mut() {
                    if at.elapsed() >= keepalive {
                        *at = Instant::now();
                        let _ = src.push_buffer(buffer.copy());
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(PwScreen { quit: Some(quit), stop, thread: Some(thread) })
}

fn pod(object: Object) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
        .map(|(c, _)| c.into_inner())
        .unwrap_or_default()
}

fn prop(key: u32, value: Value) -> Property {
    Property { key, flags: PropertyFlags::empty(), value }
}

/// The formats a copy can go into the chain as, with their GStreamer names.
const FORMATS: [(spa::param::video::VideoFormat, &str); 6] = [
    (spa::param::video::VideoFormat::BGRx, "BGRx"),
    (spa::param::video::VideoFormat::BGRA, "BGRA"),
    (spa::param::video::VideoFormat::RGBx, "RGBx"),
    (spa::param::video::VideoFormat::RGBA, "RGBA"),
    (spa::param::video::VideoFormat::xRGB, "xRGB"),
    (spa::param::video::VideoFormat::ARGB, "ARGB"),
];

fn enum_format() -> Vec<u8> {
    format_pod(FORMATS.iter().map(|(f, _)| Id(f.as_raw())).collect(), Vec::new())
}

/// The DMA-BUF formats, one for pictures with an unused fourth byte and one with alpha.
fn dmabuf_formats(layouts: &[Layout]) -> Vec<Vec<u8>> {
    use spa::param::video::VideoFormat as V;
    [(false, V::BGRx), (true, V::BGRA)].into_iter().filter_map(|(alpha, format)| {
        let modifiers: Vec<i64> = layouts.iter().filter(|l| l.alpha == alpha).map(|l| l.modifier as i64).collect();
        (!modifiers.is_empty()).then(|| format_pod(vec![Id(format.as_raw())], modifiers))
    }).collect()
}

fn format_pod(formats: Vec<Id>, modifiers: Vec<i64>) -> Vec<u8> {
    use spa::param::format::{FormatProperties as F, MediaSubtype, MediaType};
    let mut object = Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: vec![
            prop(F::MediaType.as_raw(), Value::Id(Id(MediaType::Video.as_raw()))),
            prop(F::MediaSubtype.as_raw(), Value::Id(Id(MediaSubtype::Raw.as_raw()))),
            prop(
                F::VideoFormat.as_raw(),
                Value::Choice(ChoiceValue::Id(Choice(ChoiceFlags::empty(), ChoiceEnum::Enum { default: formats[0], alternatives: formats.clone() }))),
            ),
            prop(
                F::VideoSize.as_raw(),
                Value::Choice(ChoiceValue::Rectangle(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range { default: Rectangle { width: 1920, height: 1080 }, min: Rectangle { width: 1, height: 1 }, max: Rectangle { width: 8192, height: 8192 } },
                ))),
            ),
            prop(
                F::VideoFramerate.as_raw(),
                Value::Choice(ChoiceValue::Fraction(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range { default: Fraction { num: 0, denom: 1 }, min: Fraction { num: 0, denom: 1 }, max: Fraction { num: 1000, denom: 1 } },
                ))),
            ),
        ],
    };
    if let Some(&default) = modifiers.first() {
        // The desktop picks one it can draw into.
        object.properties.insert(3, Property {
            key: F::VideoModifier.as_raw(),
            flags: PropertyFlags::from_bits_retain(spa::sys::SPA_POD_PROP_FLAG_MANDATORY | spa::sys::SPA_POD_PROP_FLAG_DONT_FIXATE),
            value: Value::Choice(ChoiceValue::Long(Choice(ChoiceFlags::empty(), ChoiceEnum::Enum { default, alternatives: modifiers }))),
        });
    }
    pod(object)
}

/// Room for the cursor metadata with a bitmap of up to `side` by `side` pixels.
fn cursor_meta_size(side: i32) -> i32 {
    (std::mem::size_of::<spa::sys::spa_meta_cursor>() + std::mem::size_of::<spa::sys::spa_meta_bitmap>()) as i32 + side * side * 4
}

/// Asked for once the format is known: system-memory buffers (or DMA-BUFs), each with room for the pointer.
fn buffer_params(dmabuf: bool) -> Vec<Vec<u8>> {
    let meta = pod(Object {
        type_: spa::utils::SpaTypes::ObjectParamMeta.as_raw(),
        id: spa::param::ParamType::Meta.as_raw(),
        properties: vec![
            prop(spa::sys::SPA_PARAM_META_type, Value::Id(Id(spa::sys::SPA_META_Cursor))),
            prop(
                spa::sys::SPA_PARAM_META_size,
                Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range { default: cursor_meta_size(64), min: cursor_meta_size(1), max: cursor_meta_size(512) },
                ))),
            ),
        ],
    });
    let header = pod(Object {
        type_: spa::utils::SpaTypes::ObjectParamMeta.as_raw(),
        id: spa::param::ParamType::Meta.as_raw(),
        properties: vec![
            prop(spa::sys::SPA_PARAM_META_type, Value::Id(Id(spa::sys::SPA_META_Header))),
            prop(spa::sys::SPA_PARAM_META_size, Value::Int(std::mem::size_of::<spa::sys::spa_meta_header>() as i32)),
        ],
    });
    let memory = if dmabuf { 1 << spa::sys::SPA_DATA_DmaBuf } else { (1 << spa::sys::SPA_DATA_MemFd) | (1 << spa::sys::SPA_DATA_MemPtr) };
    // Pictures being converted keep their buffers, so a few more than usual help.
    let count = Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Range { default: 8, min: 2, max: 16 })));
    let buffers = pod(Object {
        type_: spa::utils::SpaTypes::ObjectParamBuffers.as_raw(),
        id: spa::param::ParamType::Buffers.as_raw(),
        properties: dmabuf.then(|| prop(spa::sys::SPA_PARAM_BUFFERS_buffers, count)).into_iter().chain([prop(
            spa::sys::SPA_PARAM_BUFFERS_dataType,
            Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Flags { default: memory, flags: vec![memory] }))),
        )]).collect(),
    });
    vec![meta, header, buffers]
}

/// `SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED`, which the bindings only have for newer PipeWire.
const FIXATION_REQUIRED: u32 = 1 << 3;

/// A desktop buffer that pictures in the chain still use, by address and turn.
type Lent = (usize, u64);
/// Sent back when the last user of a DMA-BUF lets go of it.
struct Loan {
    back: pw::channel::Sender<Lent>,
    lent: Lent,
}
unsafe extern "C" fn give_back(loan: gst::glib::ffi::gpointer) {
    let loan = Box::from_raw(loan as *mut Loan);
    // The stream may be gone, and its buffers with it.
    let _ = loan.back.send(loan.lent);
}

struct Data {
    layouts: Vec<Layout>,
    back: pw::channel::Sender<Lent>,
    held: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<usize, u64>>>,
    turn: u64,
    src: AppSrc,
    hub: Arc<Hub>,
    last: Arc<Mutex<Option<(gst::Buffer, Instant)>>>,
    /// GStreamer format name, width, height of the negotiated frames.
    format: Option<(&'static str, u32, u32)>,
    logged: bool,
}

fn run(
    fd: OwnedFd,
    node: u32,
    src: AppSrc,
    last: Arc<Mutex<Option<(gst::Buffer, Instant)>>>,
    hub: Arc<Hub>,
    layouts: Vec<Layout>,
    ready: &std::sync::mpsc::Sender<Result<pw::channel::Sender<()>, String>>,
) -> Result<(), String> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|e| format!("pipewire: {e}"))?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(|e| format!("pipewire: {e}"))?;
    let core = context.connect_fd_rc(fd, None).map_err(|e| format!("pipewire: {e}"))?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "secpar-screen",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .map_err(|e| format!("pipewire: {e}"))?;
    let dmabuf = !layouts.is_empty();
    let (back_tx, back_rx) = pw::channel::channel::<Lent>();
    let held: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<usize, u64>>> = Default::default();
    let raw = stream.as_raw_ptr();
    let formats = if dmabuf { dmabuf_formats(&layouts) } else { vec![enum_format()] };
    let returned = held.clone();
    let _back = back_rx.attach(mainloop.loop_(), move |(buffer, turn)| {
        let mut held = returned.borrow_mut();
        if held.get(&buffer) == Some(&turn) {
            held.remove(&buffer);
            // SAFETY: still one of this stream's buffers (`remove_buffer` forgets the others), and
            // this is the stream's own thread.
            unsafe { pw::sys::pw_stream_queue_buffer(raw, buffer as *mut pw::sys::pw_buffer) };
        }
    });
    let data = Data { layouts, back: back_tx, held, turn: 0, src, hub, last, format: None, logged: false };
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .remove_buffer(|_, data, buffer| {
            data.held.borrow_mut().remove(&(buffer as usize));
        })
        .state_changed(|_, data, old, new| {
            if std::env::var("SECPAR_PW_DEBUG").is_ok() { eprintln!("secpar: pipewire: {old:?} -> {new:?}"); }
            if let pw::stream::StreamState::Error(e) = &new {
                eprintln!("secpar: pipewire: stream error {e} (was {old:?})");
                // The chain hears of it now instead of waiting for a frame.
                gst::element_error!(data.src, gst::ResourceError::Read, ("pipewire: {e}"));
            }
        })
        .param_changed(|stream, data, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let mut info = spa::param::video::VideoInfoRaw::default();
            if info.parse(param).is_err() {
                return;
            }
            let Some((_, name)) = FORMATS.iter().find(|(f, _)| *f == info.format()) else {
                eprintln!("secpar: pipewire: unexpected format {:?}", info.format());
                return;
            };
            let (w, h) = (info.size().width, info.size().height);
            if std::env::var("SECPAR_PW_DEBUG").is_ok() {
                eprintln!("secpar: pipewire: format {name}:{:x} {w}x{h} {:?}", info.modifier(), info.flags());
            }
            if info.as_raw().flags & FIXATION_REQUIRED != 0 {
                // The desktop hasn't picked a layout yet. The format comes again once it has.
                return;
            }
            data.format = Some((name, w, h));
            let layout = data.layouts.iter().find(|l| l.modifier == info.modifier() && l.alpha == (*name == "BGRA"));
            if !data.layouts.is_empty() && layout.is_none() {
                gst::element_error!(data.src, gst::ResourceError::Settings, ("pipewire: unexpected layout {name}:{:x} {w}x{h}", info.modifier()));
                return;
            }
            let caps = match layout {
                Some(layout) => gst::Caps::builder("video/x-raw").features(["memory:DMABuf"]).field("format", "DMA_DRM").field("drm-format", &layout.name),
                None => gst::Caps::builder("video/x-raw").features(["memory:SystemMemory"]).field("format", *name),
            };
            let caps = caps
                .field("width", w as i32)
                .field("height", h as i32)
                .field("framerate", gst::Fraction::new(0, 1))
                .build();
            data.src.set_caps(Some(&caps));
            eprintln!("secpar: pipewire: screen {w}x{h} {name}{}, pointer apart", layout.map_or(String::new(), |l| format!(" on the graphics card ({})", l.name)));
            let params = buffer_params(layout.is_some());
            let mut pods: Vec<&Pod> = params.iter().filter_map(|p| Pod::from_bytes(p)).collect();
            let _ = stream.update_params(&mut pods);
        })
        .process(|stream, data| unsafe { process(stream, data) })
        .register()
        .map_err(|e| format!("pipewire: {e}"))?;
    let mut params: Vec<&Pod> = formats.iter().filter_map(|f| Pod::from_bytes(f)).collect();
    if params.is_empty() {
        return Err("pipewire: bad format".into());
    }
    stream
        .connect(
            spa::utils::Direction::Input,
            Some(node),
            if dmabuf { pw::stream::StreamFlags::AUTOCONNECT } else { pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS },
            &mut params,
        )
        .map_err(|e| format!("pipewire: {e}"))?;
    let (quit_tx, quit_rx) = pw::channel::channel::<()>();
    let quitter = mainloop.clone();
    let _quit = quit_rx.attach(mainloop.loop_(), move |_| quitter.quit());
    let _ = ready.send(Ok(quit_tx));
    mainloop.run();
    let _ = stream.disconnect();
    Ok(())
}

/// One buffer: its pointer to the hub, its pixels (when it has any) to the chain.
unsafe fn process(stream: &pw::stream::Stream, data: &mut Data) {
    let raw = stream.as_raw_ptr();
    let b = pw::sys::pw_stream_dequeue_buffer(raw);
    if b.is_null() {
        return;
    }
    let buf = (*b).buffer;
    let frame = data.format.map_or((0, 0), |(_, w, h)| (w, h));
    let cursor = spa::sys::spa_buffer_find_meta_data(buf, spa::sys::SPA_META_Cursor, std::mem::size_of::<spa::sys::spa_meta_cursor>())
        as *const spa::sys::spa_meta_cursor;
    if !cursor.is_null() {
        let c = &*cursor;
        if c.id == 0 {
            data.hub.report(None, None, frame);
        } else {
            let shape = if c.bitmap_offset as usize >= std::mem::size_of::<spa::sys::spa_meta_cursor>() {
                let bitmap = (cursor as *const u8).add(c.bitmap_offset as usize) as *const spa::sys::spa_meta_bitmap;
                read_bitmap(&*bitmap, c.hotspot.x, c.hotspot.y)
            } else {
                None
            };
            data.hub.report(Some((c.position.x, c.position.y)), shape, frame);
        }
    }
    if let Some((name, w, h)) = data.format {
        if (*buf).n_datas > 0 {
            let d = &*(*buf).datas;
            let chunk = &*d.chunk;
            let corrupted = chunk.flags & spa::sys::SPA_CHUNK_FLAG_CORRUPTED as i32 != 0;
            if !data.layouts.is_empty() {
                if chunk.size > 0 && !corrupted && d.type_ == spa::sys::SPA_DATA_DmaBuf && (*buf).n_datas == 1 {
                    if let Some(out) = lend(data, b as usize, d, (w, h)) {
                        // The one before goes back to the desktop once the chain is done with it.
                        *data.last.lock().unwrap() = Some((out.clone(), Instant::now()));
                        let _ = data.src.push_buffer(out);
                        return;
                    }
                    // Queued below, not by the loan.
                    data.held.borrow_mut().remove(&(b as usize));
                }
            } else if !d.data.is_null() && chunk.size > 0 && !corrupted {
                let row = w as usize * 4;
                let stride = if chunk.stride > 0 { chunk.stride as usize } else { row };
                let start = (chunk.offset as usize).min(d.maxsize as usize);
                let avail = d.maxsize as usize - start;
                if stride >= row && avail >= stride * (h as usize - 1) + row {
                    let from = std::slice::from_raw_parts((d.data as *const u8).add(start), avail);
                    if let Ok(mut out) = gst::Buffer::with_size(row * h as usize) {
                        if let Some(o) = out.get_mut() {
                            if let Ok(mut map) = o.map_writable() {
                                for y in 0..h as usize {
                                    map[y * row..(y + 1) * row].copy_from_slice(&from[y * stride..y * stride + row]);
                                }
                            }
                        }
                        *data.last.lock().unwrap() = Some((out.clone(), Instant::now()));
                        let _ = data.src.push_buffer(out);
                    }
                } else if !data.logged {
                    data.logged = true;
                    eprintln!("secpar: pipewire: {name} {w}x{h} frame doesn't fit its buffer (stride {stride}, {avail} bytes)");
                }
            }
        }
    }
    pw::sys::pw_stream_queue_buffer(raw, b);
}

/// The desktop's buffer `b` as a GStreamer one. It is queued again when that is freed.
unsafe fn lend(data: &mut Data, b: usize, d: &spa::sys::spa_data, (w, h): (u32, u32)) -> Option<gst::Buffer> {
    use gstreamer_allocators::prelude::*;
    use std::os::fd::BorrowedFd;
    let fd = BorrowedFd::borrow_raw(d.fd as i32).try_clone_to_owned().ok()?;
    let chunk = &*d.chunk;
    let stride = if chunk.stride > 0 { chunk.stride } else { w as i32 * 4 };
    let size = libc::lseek(d.fd as i32, 0, libc::SEEK_END);
    let size = if size > 0 { size as usize } else { (chunk.offset as usize + stride as usize * h as usize).max(d.maxsize as usize) };
    let memory = gstreamer_allocators::DmaBufAllocator::new().alloc_dmabuf(fd, size).ok()?;
    data.turn += 1;
    let lent = (b, data.turn);
    data.held.borrow_mut().insert(lent.0, lent.1);
    let loan = Box::into_raw(Box::new(Loan { back: data.back.clone(), lent }));
    gst::ffi::gst_mini_object_set_qdata(memory.as_ptr() as *mut gst::ffi::GstMiniObject, gst::glib::ffi::g_quark_from_static_string(c"secpar-loan".as_ptr()), loan.cast(), Some(give_back));
    let format = if data.format?.0 == "BGRA" { gstreamer_video::VideoFormat::Bgra } else { gstreamer_video::VideoFormat::Bgrx };
    let mut out = gst::Buffer::new();
    let o = out.get_mut()?;
    o.append_memory(memory);
    gstreamer_video::VideoMeta::add_full(o, gstreamer_video::VideoFrameFlags::empty(), format, w, h, &[chunk.offset as usize], &[stride]).ok()?;
    Some(out)
}

/// The pointer's bitmap as RGBA, when the compositor sent a new one.
unsafe fn read_bitmap(b: &spa::sys::spa_meta_bitmap, hx: i32, hy: i32) -> Option<Shape> {
    use spa::param::video::VideoFormat as V;
    let (w, h) = (b.size.width as usize, b.size.height as usize);
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return None;
    }
    let stride = if b.stride > 0 { b.stride as usize } else { w * 4 };
    let pixels = (b as *const spa::sys::spa_meta_bitmap as *const u8).add(b.offset as usize);
    let src = std::slice::from_raw_parts(pixels, stride * (h - 1) + w * 4);
    // Byte positions of R, G, B, A in each pixel.
    let order: [usize; 4] = match V::from_raw(b.format) {
        V::RGBA | V::RGBx => [0, 1, 2, 3],
        V::BGRA | V::BGRx => [2, 1, 0, 3],
        V::ARGB | V::xRGB => [1, 2, 3, 0],
        V::ABGR | V::xBGR => [3, 2, 1, 0],
        _ => return None,
    };
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let p = &src[y * stride + x * 4..y * stride + x * 4 + 4];
            rgba.extend_from_slice(&[p[order[0]], p[order[1]], p[order[2]], p[order[3]]]);
        }
    }
    Some(Shape { rgba, width: w as u32, height: h as u32, hx, hy, name: None })
}

/// The shape as a PNG at `scale` (the picture's size over the frame's), with its hot spot.
pub fn png(shape: &Shape, scale: f32) -> Option<(Vec<u8>, i32, i32)> {
    let scale = if scale.is_finite() && scale > 0.0 { scale.min(1.0) } else { 1.0 };
    let (w, h) = (((shape.width as f32 * scale).round() as u32).max(1), ((shape.height as f32 * scale).round() as u32).max(1));
    let rgba = if (w, h) == (shape.width, shape.height) {
        shape.rgba.clone()
    } else {
        // Box filter: each output pixel averages the source pixels it covers (alpha-weighted).
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for oy in 0..h {
            let (y0, y1) = (oy * shape.height / h, ((oy + 1) * shape.height / h).max(oy * shape.height / h + 1));
            for ox in 0..w {
                let (x0, x1) = (ox * shape.width / w, ((ox + 1) * shape.width / w).max(ox * shape.width / w + 1));
                let mut sum = [0u32; 4];
                let mut n = 0;
                for y in y0..y1.min(shape.height) {
                    for x in x0..x1.min(shape.width) {
                        let p = &shape.rgba[((y * shape.width + x) * 4) as usize..][..4];
                        let a = p[3] as u32;
                        sum[0] += p[0] as u32 * a;
                        sum[1] += p[1] as u32 * a;
                        sum[2] += p[2] as u32 * a;
                        sum[3] += a;
                        n += 1;
                    }
                }
                let a = sum[3].max(1);
                out.extend_from_slice(&[(sum[0] / a) as u8, (sum[1] / a) as u8, (sum[2] / a) as u8, (sum[3] / n.max(1)) as u8]);
            }
        }
        out
    };
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    let hx = (shape.hx as f32 * w as f32 / shape.width as f32).round() as i32;
    let hy = (shape.hy as f32 * h as f32 / shape.height as f32).round() as i32;
    Some((bytes, hx, hy))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(w: u32, h: u32) -> Shape {
        let mut rgba = Vec::new();
        for i in 0..w * h {
            rgba.extend_from_slice(&[255, (i % 256) as u8, 0, 255]);
        }
        Shape { rgba, width: w, height: h, hx: 4, hy: 6, name: None }
    }

    #[test]
    fn a_shape_is_sent_at_the_picture_scale_with_its_hot_spot() {
        let (bytes, hx, hy) = png(&shape(32, 32), 0.5).unwrap();
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let reader = decoder.read_info().unwrap();
        assert_eq!((reader.info().width, reader.info().height), (16, 16));
        assert_eq!((hx, hy), (2, 3));
        // never larger than the host draws it
        let (bytes, hx, hy) = png(&shape(24, 24), 2.0).unwrap();
        let reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        assert_eq!((reader.info().width, reader.info().height, hx, hy), (24, 24, 4, 6));
    }

    #[test]
    fn the_hub_tells_only_changes() {
        let hub = Hub::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let id = hub.listen(move |p| s.lock().unwrap().push(format!("{p:?}").split(' ').next().unwrap().to_string()));
        assert!(!hub.live());
        hub.report(Some((5, 5)), Some(shape(2, 2)), (100, 100));
        hub.report(Some((5, 5)), Some(shape(2, 2)), (100, 100));
        hub.report(Some((6, 5)), None, (100, 100));
        hub.report(None, None, (100, 100));
        assert!(hub.live());
        assert_eq!(*seen.lock().unwrap(), ["Shape(Shape", "At", "At", "At"]);
        hub.unlisten(id);
        hub.report(Some((1, 1)), None, (100, 100));
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert!(hub.shape().is_some());
    }
}

/// Against a running PipeWire (and session manager): a test screen with a pointer in its metadata,
/// taken by `start` like the portal's. `XDG_RUNTIME_DIR=... cargo test --lib pwscreen_live -- --ignored`
#[cfg(test)]
pub(crate) mod live {
    use super::*;
    use gstreamer::prelude::*;
    use std::os::unix::net::UnixStream;

    pub(crate) const W: u32 = 320;
    pub(crate) const H: u32 = 180;

    pub(crate) fn producer(stop: Arc<AtomicBool>, node: std::sync::mpsc::Sender<u32>) {
        pw::init();
        let mainloop = pw::main_loop::MainLoopRc::new(None).unwrap();
        let context = pw::context::ContextRc::new(&mainloop, None).unwrap();
        let core = context.connect_rc(None).unwrap();
        let stream = pw::stream::StreamBox::new(
            &core,
            "secpar-test-screen",
            pw::properties::properties! { *pw::keys::MEDIA_CLASS => "Video/Source", *pw::keys::NODE_NAME => "secpar-test-screen" },
        )
        .unwrap();
        let _l = stream
            .add_local_listener_with_user_data(0u32)
            .param_changed(|stream, _, id, param| {
                if id != spa::param::ParamType::Format.as_raw() || param.is_none() {
                    return;
                }
                let buffers = pod(Object {
                    type_: spa::utils::SpaTypes::ObjectParamBuffers.as_raw(),
                    id: spa::param::ParamType::Buffers.as_raw(),
                    properties: vec![
                        prop(spa::sys::SPA_PARAM_BUFFERS_buffers, Value::Int(4)),
                        prop(spa::sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
                        prop(spa::sys::SPA_PARAM_BUFFERS_size, Value::Int((W * H * 4) as i32)),
                        prop(spa::sys::SPA_PARAM_BUFFERS_stride, Value::Int((W * 4) as i32)),
                    ],
                });
                let cursor = pod(Object {
                    type_: spa::utils::SpaTypes::ObjectParamMeta.as_raw(),
                    id: spa::param::ParamType::Meta.as_raw(),
                    properties: vec![
                        prop(spa::sys::SPA_PARAM_META_type, Value::Id(Id(spa::sys::SPA_META_Cursor))),
                        prop(spa::sys::SPA_PARAM_META_size, Value::Int(cursor_meta_size(16))),
                    ],
                });
                let all = [buffers, cursor];
                let mut pods: Vec<&Pod> = all.iter().filter_map(|p| Pod::from_bytes(p)).collect();
                let _ = stream.update_params(&mut pods);
            })
            .process(|stream, frame| unsafe {
                let raw = stream.as_raw_ptr();
                let b = pw::sys::pw_stream_dequeue_buffer(raw);
                if b.is_null() {
                    return;
                }
                *frame += 1;
                let buf = (*b).buffer;
                let d = &mut *(*buf).datas;
                if !d.data.is_null() && d.maxsize >= W * H * 4 {
                    std::ptr::write_bytes(d.data as *mut u8, (*frame % 200) as u8, (W * H * 4) as usize);
                    (*d.chunk).offset = 0;
                    (*d.chunk).size = W * H * 4;
                    (*d.chunk).stride = (W * 4) as i32;
                }
                let c = spa::sys::spa_buffer_find_meta_data(buf, spa::sys::SPA_META_Cursor, std::mem::size_of::<spa::sys::spa_meta_cursor>())
                    as *mut spa::sys::spa_meta_cursor;
                if !c.is_null() {
                    (*c).id = 1;
                    (*c).position = spa::sys::spa_point { x: 10 + (*frame % 3) as i32, y: 20 };
                    (*c).hotspot = spa::sys::spa_point { x: 1, y: 2 };
                    (*c).bitmap_offset = std::mem::size_of::<spa::sys::spa_meta_cursor>() as u32;
                    let bm = (c as *mut u8).add((*c).bitmap_offset as usize) as *mut spa::sys::spa_meta_bitmap;
                    (*bm).format = spa::param::video::VideoFormat::BGRA.as_raw();
                    (*bm).size = spa::sys::spa_rectangle { width: 16, height: 16 };
                    (*bm).stride = 64;
                    (*bm).offset = std::mem::size_of::<spa::sys::spa_meta_bitmap>() as u32;
                    let px = (bm as *mut u8).add((*bm).offset as usize);
                    for i in 0..16 * 16 {
                        // blue, opaque, in BGRA
                        std::ptr::copy_nonoverlapping([255u8, 0, 0, 255].as_ptr(), px.add(i * 4), 4);
                    }
                }
                pw::sys::pw_stream_queue_buffer(raw, b);
            })
            .register()
            .unwrap();
        let format = {
            use spa::param::format::{FormatProperties as F, MediaSubtype, MediaType};
            pod(Object {
                type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
                id: spa::param::ParamType::EnumFormat.as_raw(),
                properties: vec![
                    prop(F::MediaType.as_raw(), Value::Id(Id(MediaType::Video.as_raw()))),
                    prop(F::MediaSubtype.as_raw(), Value::Id(Id(MediaSubtype::Raw.as_raw()))),
                    prop(F::VideoFormat.as_raw(), Value::Id(Id(spa::param::video::VideoFormat::BGRx.as_raw()))),
                    prop(F::VideoSize.as_raw(), Value::Rectangle(Rectangle { width: W, height: H })),
                    prop(F::VideoFramerate.as_raw(), Value::Fraction(Fraction { num: 30, denom: 1 })),
                ],
            })
        };
        let mut params = [Pod::from_bytes(&format).unwrap()];
        stream
            .connect(spa::utils::Direction::Output, None, pw::stream::StreamFlags::DRIVER | pw::stream::StreamFlags::MAP_BUFFERS, &mut params)
            .unwrap();
        let timer_stream = stream.as_raw_ptr();
        let timer = mainloop.loop_().add_timer(move |_| unsafe {
            pw::sys::pw_stream_trigger_process(timer_stream);
        });
        timer.update_timer(Some(Duration::from_millis(33)), Some(Duration::from_millis(33))).into_result().unwrap();
        let mut sent = false;
        while !stop.load(Ordering::Relaxed) {
            mainloop.loop_().iterate(pw::loop_::Timeout::Finite(Duration::from_millis(20)));
            if !sent && stream.node_id() != u32::MAX {
                sent = true;
                let _ = node.send(stream.node_id());
            }
        }
    }

    #[test]
    #[ignore]
    fn pwscreen_live_frames_and_pointer_come_through() {
        frames_and_pointer_come_through();
        // and again in the same process, as a new chain for a new size does
        frames_and_pointer_come_through();
    }

    fn frames_and_pointer_come_through() {
        gst::init().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (node_tx, node_rx) = std::sync::mpsc::channel();
        let p_stop = stop.clone();
        let producer = std::thread::spawn(move || producer(p_stop, node_tx));
        let node = node_rx.recv_timeout(Duration::from_secs(5)).expect("test screen node");
        // the session manager has to have seen the node before it can link a stream to it
        std::thread::sleep(Duration::from_millis(300));
        let pipeline = gst::parse::launch(&format!("{SOURCE} ! videoconvert ! video/x-raw,format=I420 ! appsink name=out sync=false"))
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
        let src = pipeline.by_name("screen").unwrap().downcast::<AppSrc>().unwrap();
        let sink = pipeline.by_name("out").unwrap().downcast::<gstreamer_app::AppSink>().unwrap();
        let hub = Arc::new(Hub::default());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        hub.listen(move |p| s.lock().unwrap().push(p.clone()));
        let socket = UnixStream::connect(std::path::Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join("pipewire-0")).unwrap();
        let screen = start(socket.into(), node, src, Duration::from_millis(100), hub.clone(), Vec::new()).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let mut frames = 0;
        let deadline = Instant::now() + Duration::from_secs(5);
        while frames < 10 && Instant::now() < deadline {
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(200)) {
                let caps = sample.caps().unwrap().structure(0).unwrap().to_owned();
                assert_eq!((caps.get::<i32>("width").unwrap(), caps.get::<i32>("height").unwrap()), (W as i32, H as i32));
                frames += 1;
            }
        }
        drop(screen);
        let _ = pipeline.set_state(gst::State::Null);
        stop.store(true, Ordering::Relaxed);
        let _ = producer.join();
        assert!(frames >= 10, "only {frames} frames");
        assert!(hub.live());
        let shape = hub.shape().expect("a shape");
        assert_eq!((shape.width, shape.height, shape.hx, shape.hy), (16, 16, 1, 2));
        assert_eq!(&shape.rgba[..4], &[0, 0, 255, 255], "BGRA blue comes out RGBA blue");
        assert_eq!(hub.frame(), (W, H));
        let moves = seen.lock().unwrap().iter().filter(|p| matches!(p, Pointer::At { y: 20, visible: true, .. })).count();
        assert!(moves >= 3, "{moves} moves");
    }
}
