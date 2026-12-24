//! Windows cameras that only DirectShow sees. Virtual cameras such as OBS Virtual Camera, NVIDIA
//! Broadcast and phone or action camera apps register a DirectShow source and no Media Foundation
//! one, so SDL never lists them. These are read through a filter graph: the camera, Windows' own
//! sample grabber and a null renderer. The camera is asked for a format read here as it is; only one
//! that has none of them goes through whatever converter Windows puts in between.
#![allow(non_snake_case)]
use secpar_stream::picture::{to_rgb, Layout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::core::{implement, interface, w, Interface, IUnknown, IUnknown_Vtbl, BOOL, GUID, HRESULT};
use windows::Win32::Media::DirectShow::{IAMStreamConfig, IBaseFilter, ICaptureGraphBuilder2, ICreateDevEnum, IGraphBuilder, IMediaControl, IMediaFilter};
use windows::Win32::Media::MediaFoundation::{
    AM_MEDIA_TYPE, CLSID_CaptureGraphBuilder2, CLSID_FilterGraph, CLSID_SystemDeviceEnum, CLSID_VideoInputDeviceCategory, FORMAT_VideoInfo,
    MEDIASUBTYPE_NV12, MEDIASUBTYPE_RGB24, MEDIASUBTYPE_RGB32, MEDIASUBTYPE_YUY2, MEDIATYPE_Video, PIN_CATEGORY_CAPTURE, VIDEOINFOHEADER,
};
use windows::Win32::System::Com::StructuredStorage::IPropertyBag;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IEnumMoniker, IMoniker, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_BSTR};

const fn fourcc(code: &[u8; 4]) -> GUID {
    GUID::from_values(u32::from_le_bytes(*code), 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71])
}
const I420: GUID = fourcc(b"I420");
const IYUV: GUID = fourcc(b"IYUV");
const UYVY: GUID = fourcc(b"UYVY");
const MJPG: GUID = fourcc(b"MJPG");
/// What is read here without Windows' converters, the cheapest first.
const READ: [(GUID, &str); 8] = [
    (MEDIASUBTYPE_NV12, "NV12"),
    (I420, "I420"),
    (IYUV, "IYUV"),
    (MEDIASUBTYPE_YUY2, "YUY2"),
    (UYVY, "UYVY"),
    (MEDIASUBTYPE_RGB24, "RGB24"),
    (MEDIASUBTYPE_RGB32, "RGB32"),
    (MJPG, "MJPG"),
];

/// Windows' sample grabber and null renderer (qedit.dll, still part of Windows 10 and 11).
const CLSID_SAMPLE_GRABBER: GUID = GUID::from_u128(0xc1f400a0_3f08_11d3_9f0b_006008039e37);
const CLSID_NULL_RENDERER: GUID = GUID::from_u128(0xc1f400a4_3f08_11d3_9f0b_006008039e37);
#[interface("6b652fff-11fe-4fce-92ad-0266b5d7c78f")]
unsafe trait ISampleGrabber: IUnknown {
    fn SetOneShot(&self, one_shot: BOOL) -> HRESULT;
    fn SetMediaType(&self, kind: *const AM_MEDIA_TYPE) -> HRESULT;
    fn GetConnectedMediaType(&self, kind: *mut AM_MEDIA_TYPE) -> HRESULT;
    fn SetBufferSamples(&self, buffer: BOOL) -> HRESULT;
    fn GetCurrentBuffer(&self, size: *mut i32, buffer: *mut i32) -> HRESULT;
    fn GetCurrentSample(&self, sample: *mut *mut core::ffi::c_void) -> HRESULT;
    fn SetCallback(&self, callback: *mut core::ffi::c_void, which: i32) -> HRESULT;
}

#[interface("0579154a-2b53-4994-b0d0-e773148eff85")]
unsafe trait ISampleGrabberCB: IUnknown {
    fn SampleCB(&self, time: f64, sample: *mut core::ffi::c_void) -> HRESULT;
    fn BufferCB(&self, time: f64, buffer: *const u8, len: i32) -> HRESULT;
}

/// The newest picture the camera handed over, until it is taken.
#[derive(Default)]
struct Newest {
    picture: Mutex<Option<Vec<u8>>>,
    came: Condvar,
}

#[implement(ISampleGrabberCB)]
struct Grab(Arc<Newest>);

impl ISampleGrabberCB_Impl for Grab_Impl {
    unsafe fn SampleCB(&self, _: f64, _: *mut core::ffi::c_void) -> HRESULT {
        HRESULT(0)
    }
    unsafe fn BufferCB(&self, _: f64, buffer: *const u8, len: i32) -> HRESULT {
        if !buffer.is_null() && len > 0 {
            // SAFETY: DirectShow lends `len` bytes for the length of this call.
            let picture = unsafe { std::slice::from_raw_parts(buffer, len as usize) };
            let mut held = self.0.picture.lock().unwrap_or_else(|e| e.into_inner());
            let mut room = held.take().unwrap_or_default();
            room.clear();
            room.extend_from_slice(picture);
            *held = Some(room);
            self.0.came.notify_one();
        }
        HRESULT(0)
    }
}

/// COM for this thread while it lives. A thread that already has COM in another mode keeps it.
struct Com(bool);
impl Com {
    fn init() -> Com {
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// The DirectShow cameras here, by name, with what opens them.
fn devices() -> Vec<(String, IMoniker)> {
    let mut out = Vec::new();
    // SAFETY: plain COM calls; every out-value is checked before use.
    unsafe {
        let Ok(devenum) = CoCreateInstance::<_, ICreateDevEnum>(&CLSID_SystemDeviceEnum, None, CLSCTX_INPROC_SERVER) else { return out };
        let mut list: Option<IEnumMoniker> = None;
        if devenum.CreateClassEnumerator(&CLSID_VideoInputDeviceCategory, &mut list, 0).is_err() {
            return out;
        }
        let Some(list) = list else { return out };
        loop {
            let mut one = [None];
            if list.Next(&mut one, None).is_err() {
                break;
            }
            let Some(moniker) = one[0].take() else { break };
            let Ok(bag) = moniker.BindToStorage::<_, _, IPropertyBag>(None, None) else { continue };
            let mut value = VARIANT::default();
            if bag.Read(w!("FriendlyName"), &mut value, None).is_ok() && value.Anonymous.Anonymous.vt == VT_BSTR {
                let name = value.Anonymous.Anonymous.Anonymous.bstrVal.to_string();
                let name = name.trim().to_string();
                if !name.is_empty() && !name.contains("Secpar Camera") {
                    out.push((name, moniker));
                }
            }
            let _ = VariantClear(&mut value);
        }
    }
    out
}

/// The DirectShow cameras here, by name.
pub fn cameras() -> Vec<String> {
    let _com = Com::init();
    devices().into_iter().map(|(name, _)| name).collect()
}

/// Frees what an AM_MEDIA_TYPE points at (FreeMediaType, which no import library offers).
unsafe fn free(kind: &mut AM_MEDIA_TYPE) {
    unsafe {
        if !kind.pbFormat.is_null() {
            CoTaskMemFree(Some(kind.pbFormat as *const _));
            kind.pbFormat = std::ptr::null_mut();
            kind.cbFormat = 0;
        }
        std::mem::ManuallyDrop::drop(&mut kind.pUnk);
    }
}

/// The camera's own format settings; not every camera has them.
unsafe fn settings(builder: &ICaptureGraphBuilder2, camera: &IBaseFilter) -> Option<IAMStreamConfig> {
    unsafe {
        let mut config: *mut core::ffi::c_void = std::ptr::null_mut();
        builder.FindInterface(Some(&PIN_CATEGORY_CAPTURE), Some(&MEDIATYPE_Video), camera, &IAMStreamConfig::IID, &mut config).ok()?;
        (!config.is_null()).then(|| IAMStreamConfig::from_raw(config))
    }
}

/// How far a camera's format is from the `want`ed size at 30: smaller is better. A bigger picture is scaled
/// down, a smaller or slow one is the last resort. `interval` is 100 ns units a picture, 0 unknown.
fn distance(w: i64, h: i64, interval: i64, want: (u32, u32)) -> i64 {
    let (ww, wh) = (want.0 as i64, want.1 as i64);
    let pixels = ww * wh;
    let size = if w >= ww && h >= wh { w * h - pixels } else { (1 << 30) + pixels - (w * h).min(pixels) };
    // Below 24 pictures a second.
    if interval > 416_667 { size + (1 << 40) } else { size }
}

/// The camera's formats read here, best first: (format, its place in the camera's list).
unsafe fn formats(config: &IAMStreamConfig, want: (u32, u32)) -> Vec<(GUID, i32)> {
    let mut found: Vec<(i64, usize, i32)> = Vec::new();
    unsafe {
        let (mut count, mut size) = (0, 0);
        if config.GetNumberOfCapabilities(&mut count, &mut size).is_err() {
            return Vec::new();
        }
        let mut caps = vec![0u8; size.max(0) as usize + 64];
        for i in 0..count {
            let mut kind: *mut AM_MEDIA_TYPE = std::ptr::null_mut();
            if config.GetStreamCaps(i, &mut kind, caps.as_mut_ptr()).is_err() || kind.is_null() {
                continue;
            }
            let k = &mut *kind;
            if k.formattype == FORMAT_VideoInfo && !k.pbFormat.is_null() && k.cbFormat as usize >= std::mem::size_of::<VIDEOINFOHEADER>() {
                let info = &*(k.pbFormat as *const VIDEOINFOHEADER);
                let away = distance(info.bmiHeader.biWidth as i64, (info.bmiHeader.biHeight as i64).abs(), info.AvgTimePerFrame, want);
                if let Some(at) = READ.iter().position(|(g, _)| *g == k.subtype) {
                    found.push((away, at, i));
                }
            }
            free(k);
            CoTaskMemFree(Some(kind as *const _));
        }
    }
    found.sort();
    let mut out: Vec<(GUID, i32)> = Vec::new();
    for (_, at, i) in found {
        if !out.iter().any(|(g, _)| *g == READ[at].0) {
            out.push((READ[at].0, i));
        }
    }
    out
}

/// Sets the camera to the format at `place` in its own list.
unsafe fn set_format(config: &IAMStreamConfig, place: i32) {
    unsafe {
        let (mut count, mut size) = (0, 0);
        if config.GetNumberOfCapabilities(&mut count, &mut size).is_err() {
            return;
        }
        let mut caps = vec![0u8; size.max(0) as usize + 64];
        let mut kind: *mut AM_MEDIA_TYPE = std::ptr::null_mut();
        if config.GetStreamCaps(place, &mut kind, caps.as_mut_ptr()).is_ok() && !kind.is_null() {
            let _ = config.SetFormat(kind);
            free(&mut *kind);
            CoTaskMemFree(Some(kind as *const _));
        }
    }
}

/// A camera graph that is running, and the picture its grabber holds.
struct Graph {
    control: IMediaControl,
    newest: Arc<Newest>,
    subtype: GUID,
    width: usize,
    height: usize,
    /// RGB rows come bottom-up unless the height is negative.
    top_down: bool,
}

impl Drop for Graph {
    fn drop(&mut self) {
        let _ = unsafe { self.control.Stop() };
    }
}

/// The camera behind `moniker` set to the format at `place` in its list, its grabber taking
/// `subtype`. DirectShow adds whatever converter is needed in between, when Windows has one.
unsafe fn open(moniker: &IMoniker, subtype: GUID, place: Option<i32>) -> Result<Graph, String> {
    let opened = |e: windows::core::Error| format!("The camera could not be opened ({:#010x})", e.code().0 as u32);
    unsafe {
        let camera: IBaseFilter = moniker.BindToObject(None, None).map_err(opened)?;
        let graph: IGraphBuilder = CoCreateInstance(&CLSID_FilterGraph, None, CLSCTX_INPROC_SERVER).map_err(opened)?;
        let builder: ICaptureGraphBuilder2 = CoCreateInstance(&CLSID_CaptureGraphBuilder2, None, CLSCTX_INPROC_SERVER).map_err(opened)?;
        builder.SetFiltergraph(&graph).map_err(opened)?;
        graph.AddFilter(&camera, w!("Camera")).map_err(opened)?;
        if let (Some(place), Some(config)) = (place, settings(&builder, &camera)) {
            set_format(&config, place);
        }
        let grab_filter: IBaseFilter =
            CoCreateInstance(&CLSID_SAMPLE_GRABBER, None, CLSCTX_INPROC_SERVER).map_err(|_| "The camera could not be opened (Windows' sample grabber is missing)".to_string())?;
        graph.AddFilter(&grab_filter, w!("Grabber")).map_err(opened)?;
        let grabber: ISampleGrabber = grab_filter.cast().map_err(opened)?;
        let wanted = AM_MEDIA_TYPE { majortype: MEDIATYPE_Video, subtype, formattype: FORMAT_VideoInfo, ..Default::default() };
        grabber.SetMediaType(&wanted).ok().map_err(opened)?;
        let _ = grabber.SetOneShot(false.into());
        let _ = grabber.SetBufferSamples(false.into());
        let newest = Arc::new(Newest::default());
        let grab: ISampleGrabberCB = Grab(newest.clone()).into();
        grabber.SetCallback(grab.as_raw(), 1).ok().map_err(opened)?;
        let null: IBaseFilter = CoCreateInstance(&CLSID_NULL_RENDERER, None, CLSCTX_INPROC_SERVER).map_err(opened)?;
        graph.AddFilter(&null, w!("Null")).map_err(opened)?;
        builder
            .RenderStream(Some(&PIN_CATEGORY_CAPTURE), &MEDIATYPE_Video, &camera, &grab_filter, &null)
            .or_else(|_| builder.RenderStream(None, &MEDIATYPE_Video, &camera, &grab_filter, &null))
            .map_err(opened)?;
        // Fails too when nothing was connected: a camera without formats renders "without error".
        let mut got = AM_MEDIA_TYPE::default();
        grabber.GetConnectedMediaType(&mut got).ok().map_err(opened)?;
        let size = (!got.pbFormat.is_null() && got.formattype == FORMAT_VideoInfo && got.cbFormat as usize >= std::mem::size_of::<VIDEOINFOHEADER>()).then(|| {
            let info = &*(got.pbFormat as *const VIDEOINFOHEADER);
            (info.bmiHeader.biWidth, info.bmiHeader.biHeight)
        });
        free(&mut got);
        let (w, h) = size.filter(|(w, h)| *w > 0 && *h != 0).ok_or("The camera could not be opened")?;
        let control: IMediaControl = graph.cast().map_err(opened)?;
        let graph = Graph { control, newest, subtype, width: w as usize, height: h.unsigned_abs() as usize, top_down: h < 0 };
        // No clock: pictures pass as they come. OBS stamps its own with the time since Windows started,
        // and a graph that counts from 0 held the first one back for days.
        graph.control.cast::<IMediaFilter>().and_then(|f| f.SetSyncSource(None)).map_err(opened)?;
        graph.control.Run().map_err(|_| "The camera could not start".to_string())?;
        Ok(graph)
    }
}

/// How many formats the camera behind `moniker` has, and the ones that are read here. None when it
/// doesn't say.
unsafe fn offered(moniker: &IMoniker, want: (u32, u32)) -> Option<(i32, Vec<(GUID, i32)>)> {
    unsafe {
        let camera: IBaseFilter = moniker.BindToObject(None, None).ok()?;
        let graph: IGraphBuilder = CoCreateInstance(&CLSID_FilterGraph, None, CLSCTX_INPROC_SERVER).ok()?;
        let builder: ICaptureGraphBuilder2 = CoCreateInstance(&CLSID_CaptureGraphBuilder2, None, CLSCTX_INPROC_SERVER).ok()?;
        builder.SetFiltergraph(&graph).ok()?;
        graph.AddFilter(&camera, w!("Camera")).ok()?;
        let config = settings(&builder, &camera)?;
        let (mut count, mut size) = (0, 0);
        config.GetNumberOfCapabilities(&mut count, &mut size).ok()?;
        Some((count, formats(&config, want)))
    }
}

/// How this format's bytes are laid out; None for MJPG, which is a JPEG a picture.
fn layout(subtype: GUID) -> Option<Layout> {
    Some(match subtype {
        MEDIASUBTYPE_NV12 => Layout::Nv12,
        I420 | IYUV => Layout::I420,
        MEDIASUBTYPE_YUY2 => Layout::Yuy2,
        UYVY => Layout::Uyvy,
        MEDIASUBTYPE_RGB32 => Layout::Bgr32,
        MEDIASUBTYPE_RGB24 => Layout::Bgr24,
        _ => return None,
    })
}

/// Sends the DirectShow camera at `index` in [cameras] as [super::run] does, until `stop` or the
/// feed closes.
pub fn run(index: usize, out: &mut super::Out, stop: &AtomicBool) -> Result<(), String> {
    let _com = Com::init();
    let moniker = devices().into_iter().nth(index).map(|(_, m)| m).ok_or(super::NO_CAMERA)?;
    // SAFETY (all three): COM objects are reference counted by their wrappers.
    let (count, offered) = unsafe { offered(&moniker, out.size) }.map_or((None, Vec::new()), |(n, f)| (Some(n), f));
    let mut problem = None;
    let ways = offered.into_iter().map(|(g, i)| (g, Some(i))).chain([MEDIASUBTYPE_RGB24, MEDIASUBTYPE_YUY2, MEDIASUBTYPE_NV12].map(|g| (g, None)));
    let mut graph = None;
    for (subtype, place) in ways {
        match unsafe { open(&moniker, subtype, place) } {
            Ok(g) => {
                graph = Some(g);
                break;
            }
            Err(e) => {
                let name = READ.iter().find(|(g, _)| *g == subtype).map_or("?", |(_, n)| n);
                secpar_client::connlog::note("cam", "client", &format!("{} as {name}, {count:?} formats: {e}", out.camera), 0);
                problem.get_or_insert(e);
            }
        }
    }
    let Some(graph) = graph else {
        // OBS's camera has no formats until it was started once: OBS writes down its size then.
        return Err(if count == Some(0) { format!("{} is not started", out.camera) } else { problem.unwrap_or_default() });
    };
    let (w, h, layout) = (graph.width, graph.height, layout(graph.subtype));
    let format = READ.iter().find(|(g, _)| *g == graph.subtype).map_or("?", |(_, n)| n);
    secpar_client::connlog::note("cam", "client", &format!("opened {} through DirectShow: {w}x{h} {format}", out.camera), 0);
    let mut rgb = vec![0u8; w * 3 * h];
    let opened = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let raw = {
            let held = graph.newest.picture.lock().unwrap_or_else(|e| e.into_inner());
            let (mut held, _) = graph.newest.came.wait_timeout_while(held, Duration::from_millis(100), |p| p.is_none()).unwrap_or_else(|e| e.into_inner());
            held.take()
        };
        let Some(raw) = raw else {
            if let Some(why) = super::silent(out, opened) {
                return Err(why);
            }
            continue;
        };
        if !out.due() {
            continue;
        }
        let picture = if let Some(layout) = layout {
            let read = to_rgb(layout, w, h, !graph.top_down, &raw, &mut rgb);
            read.then(|| super::fit(w as i32, h as i32, w * 3, &rgb, out.size)).flatten()
        } else {
            image::load_from_memory_with_format(&raw, image::ImageFormat::Jpeg).ok().and_then(|picture| {
                let picture = picture.into_rgb8();
                super::fit(picture.width() as i32, picture.height() as i32, picture.width() as usize * 3, picture.as_raw(), out.size)
            })
        };
        let Some(picture) = picture else {
            super::unread(out, opened)?;
            continue;
        };
        if !out.send(&picture)? {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_read_here_has_a_layout() {
        for (subtype, name) in READ {
            assert_eq!(layout(subtype).is_none(), name == "MJPG", "{name}");
        }
    }

    #[test]
    fn the_size_nearest_720p_at_full_speed_wins() {
        let thirty = 333_333;
        let distance = |w, h, interval| distance(w, h, interval, (1280, 720));
        assert!(distance(1280, 720, thirty) < distance(1920, 1080, thirty));
        assert!(distance(1920, 1080, thirty) < distance(1024, 576, thirty));
        assert!(distance(1024, 576, thirty) < distance(1280, 720, 1_000_000), "10 pictures a second");
        assert!(distance(1920, 1080, 0) < distance(640, 480, 0), "a camera that doesn't say how fast");
        assert!(super::distance(1920, 1080, thirty, (1920, 1080)) < super::distance(1280, 720, thirty, (1920, 1080)));
    }
}
