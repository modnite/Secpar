//! Windows cameras that only DirectShow sees. Virtual cameras such as OBS Virtual Camera and
//! NVIDIA Broadcast register a DirectShow source and no Media Foundation one, so SDL never lists
//! them. These are read through a filter graph: the camera, Windows' own sample grabber asking for
//! RGB24 (DirectShow puts any converter needed in between), and a null renderer.
#![allow(non_snake_case)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use windows::core::{interface, w, Interface, IUnknown, IUnknown_Vtbl, BOOL, GUID, HRESULT};
use windows::Win32::Media::DirectShow::{IAMStreamConfig, IBaseFilter, ICaptureGraphBuilder2, ICreateDevEnum, IGraphBuilder, IMediaControl};
use windows::Win32::Media::MediaFoundation::{
    AM_MEDIA_TYPE, CLSID_CaptureGraphBuilder2, CLSID_FilterGraph, CLSID_SystemDeviceEnum, CLSID_VideoInputDeviceCategory, FORMAT_VideoInfo,
    MEDIASUBTYPE_NV12, MEDIASUBTYPE_RGB24, MEDIASUBTYPE_YUY2, MEDIATYPE_Video, PIN_CATEGORY_CAPTURE, VIDEOINFOHEADER,
};
use windows::Win32::System::Com::StructuredStorage::IPropertyBag;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IEnumMoniker, IMoniker, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_BSTR};

/// Windows' sample grabber and null renderer (qedit.dll, still part of Windows 10 and 11).
const CLSID_SAMPLE_GRABBER: GUID = GUID::from_u128(0xc1f400a0_3f08_11d3_9f0b_006008039e37);
const CLSID_NULL_RENDERER: GUID = GUID::from_u128(0xc1f400a4_3f08_11d3_9f0b_006008039e37);
/// VFW_E_WRONG_STATE: the grabber has no picture yet.
const NOT_YET: HRESULT = HRESULT(0x80040227_u32 as i32);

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

/// Asks the camera for the size nearest 1280x720 it offers (wider pictures are cropped anyway).
/// Cameras without IAMStreamConfig give what they give.
unsafe fn prefer_720p(builder: &ICaptureGraphBuilder2, camera: &IBaseFilter) {
    unsafe {
        let mut config: *mut core::ffi::c_void = std::ptr::null_mut();
        if builder.FindInterface(Some(&PIN_CATEGORY_CAPTURE), Some(&MEDIATYPE_Video), camera, &IAMStreamConfig::IID, &mut config).is_err() || config.is_null() {
            return;
        }
        let config = IAMStreamConfig::from_raw(config);
        let (mut count, mut size) = (0, 0);
        if config.GetNumberOfCapabilities(&mut count, &mut size).is_err() {
            return;
        }
        let mut caps = vec![0u8; size.max(0) as usize + 64];
        let mut best: Option<(u64, i32)> = None;
        for i in 0..count {
            let mut kind: *mut AM_MEDIA_TYPE = std::ptr::null_mut();
            if config.GetStreamCaps(i, &mut kind, caps.as_mut_ptr()).is_err() || kind.is_null() {
                continue;
            }
            let k = &mut *kind;
            if k.formattype == FORMAT_VideoInfo && !k.pbFormat.is_null() && k.cbFormat as usize >= std::mem::size_of::<VIDEOINFOHEADER>() {
                let info = &*(k.pbFormat as *const VIDEOINFOHEADER);
                let (w, h) = (info.bmiHeader.biWidth as i64, (info.bmiHeader.biHeight as i64).abs());
                // Closest to 1280x720 by pixel count, never below it when a bigger one is offered.
                let score = if w >= 1280 && h >= 720 { (w * h - 1280 * 720) as u64 } else { 1 << 40 | (1280 * 720 - (w * h).min(1280 * 720)) as u64 };
                if best.is_none_or(|(s, _)| score < s) {
                    best = Some((score, i));
                }
            }
            free(k);
            CoTaskMemFree(Some(kind as *const _));
        }
        if let Some((_, i)) = best {
            let mut kind: *mut AM_MEDIA_TYPE = std::ptr::null_mut();
            if config.GetStreamCaps(i, &mut kind, caps.as_mut_ptr()).is_ok() && !kind.is_null() {
                let _ = config.SetFormat(kind);
                free(&mut *kind);
                CoTaskMemFree(Some(kind as *const _));
            }
        }
    }
}

/// A camera graph that is running, and the picture its grabber holds.
struct Graph {
    control: IMediaControl,
    grabber: ISampleGrabber,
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

/// The camera behind `moniker`, its grabber taking `subtype`. DirectShow adds whatever converter
/// the camera needs to give that, when Windows has one.
unsafe fn open(moniker: &IMoniker, subtype: GUID) -> Result<Graph, String> {
    let opened = |_| "The camera could not be opened".to_string();
    unsafe {
        let camera: IBaseFilter = moniker.BindToObject(None, None).map_err(opened)?;
        let graph: IGraphBuilder = CoCreateInstance(&CLSID_FilterGraph, None, CLSCTX_INPROC_SERVER).map_err(opened)?;
        let builder: ICaptureGraphBuilder2 = CoCreateInstance(&CLSID_CaptureGraphBuilder2, None, CLSCTX_INPROC_SERVER).map_err(opened)?;
        builder.SetFiltergraph(&graph).map_err(opened)?;
        graph.AddFilter(&camera, w!("Camera")).map_err(opened)?;
        prefer_720p(&builder, &camera);
        let grab_filter: IBaseFilter =
            CoCreateInstance(&CLSID_SAMPLE_GRABBER, None, CLSCTX_INPROC_SERVER).map_err(|_| "The camera could not be opened (Windows' sample grabber is missing)".to_string())?;
        graph.AddFilter(&grab_filter, w!("Grabber")).map_err(opened)?;
        let grabber: ISampleGrabber = grab_filter.cast().map_err(opened)?;
        let wanted = AM_MEDIA_TYPE { majortype: MEDIATYPE_Video, subtype, formattype: FORMAT_VideoInfo, ..Default::default() };
        grabber.SetMediaType(&wanted).ok().map_err(opened)?;
        let _ = grabber.SetOneShot(false.into());
        grabber.SetBufferSamples(true.into()).ok().map_err(opened)?;
        let null: IBaseFilter = CoCreateInstance(&CLSID_NULL_RENDERER, None, CLSCTX_INPROC_SERVER).map_err(opened)?;
        graph.AddFilter(&null, w!("Null")).map_err(opened)?;
        builder
            .RenderStream(Some(&PIN_CATEGORY_CAPTURE), &MEDIATYPE_Video, &camera, &grab_filter, &null)
            .or_else(|_| builder.RenderStream(None, &MEDIATYPE_Video, &camera, &grab_filter, &null))
            .map_err(|e| format!("The camera could not be opened ({:#010x})", e.code().0 as u32))?;
        let mut got = AM_MEDIA_TYPE::default();
        grabber.GetConnectedMediaType(&mut got).ok().map_err(opened)?;
        let size = (!got.pbFormat.is_null() && got.formattype == FORMAT_VideoInfo && got.cbFormat as usize >= std::mem::size_of::<VIDEOINFOHEADER>()).then(|| {
            let info = &*(got.pbFormat as *const VIDEOINFOHEADER);
            (info.bmiHeader.biWidth, info.bmiHeader.biHeight)
        });
        free(&mut got);
        let (w, h) = size.filter(|(w, h)| *w > 0 && *h != 0).ok_or("The camera could not be opened")?;
        let control: IMediaControl = graph.cast().map_err(opened)?;
        let graph = Graph { control, grabber, subtype, width: w as usize, height: h.unsigned_abs() as usize, top_down: h < 0 || subtype != MEDIASUBTYPE_RGB24 };
        graph.control.Run().map_err(|_| "The camera could not start".to_string())?;
        Ok(graph)
    }
}

/// Bytes in one picture of `subtype`.
fn frame_bytes(subtype: GUID, w: usize, h: usize) -> usize {
    match subtype {
        s if s == MEDIASUBTYPE_YUY2 => w * 2 * h,
        s if s == MEDIASUBTYPE_NV12 => w * h + w.div_ceil(2) * 2 * h.div_ceil(2),
        _ => (w * 3).next_multiple_of(4) * h,
    }
}

/// BT.601 limited range, as webcams send it.
fn yuv(y: u8, u: u8, v: u8) -> [u8; 3] {
    let (c, d, e) = (y as i32 - 16, u as i32 - 128, v as i32 - 128);
    let clamp = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
    [clamp(298 * c + 409 * e), clamp(298 * c - 100 * d - 208 * e), clamp(298 * c + 516 * d)]
}

/// One grabbed picture (`subtype`, `w` x `h`) as top-down RGB rows of `w * 3` bytes.
fn to_rgb(subtype: GUID, w: usize, h: usize, top_down: bool, raw: &[u8], rgb: &mut [u8]) {
    for row in 0..h {
        let to = &mut rgb[row * w * 3..][..w * 3];
        if subtype == MEDIASUBTYPE_YUY2 {
            let line = &raw[row * w * 2..][..w * 2];
            for (x, px) in to.chunks_exact_mut(3).enumerate() {
                let pair = &line[(x / 2) * 4..][..4];
                px.copy_from_slice(&yuv(line[x * 2], pair[1], pair[3]));
            }
        } else if subtype == MEDIASUBTYPE_NV12 {
            let luma = &raw[row * w..][..w];
            let chroma = &raw[w * h + (row / 2) * w.div_ceil(2) * 2..][..w.div_ceil(2) * 2];
            for (x, px) in to.chunks_exact_mut(3).enumerate() {
                px.copy_from_slice(&yuv(luma[x], chroma[(x / 2) * 2], chroma[(x / 2) * 2 + 1]));
            }
        } else {
            let stride = (w * 3).next_multiple_of(4);
            let from = &raw[(if top_down { row } else { h - 1 - row }) * stride..][..w * 3];
            for (t, f) in to.chunks_exact_mut(3).zip(from.chunks_exact(3)) {
                t.copy_from_slice(&[f[2], f[1], f[0]]);
            }
        }
    }
}

/// Sends the DirectShow camera `name` as [super::run] does, until `stop` or the feed closes.
pub fn run(name: &str, feed: &mpsc::Sender<(u32, Vec<u8>)>, stop: &AtomicBool) -> Result<(), String> {
    let _com = Com::init();
    let moniker = devices().into_iter().find(|(n, _)| n == name).map(|(_, m)| m).ok_or("No camera found on this device")?;
    // RGB first, through Windows' own converters; a camera Windows has no converter for is read as
    // it is, in the two formats webcams and virtual cameras send most.
    let mut problem = String::new();
    let mut graph = None;
    for subtype in [MEDIASUBTYPE_RGB24, MEDIASUBTYPE_YUY2, MEDIASUBTYPE_NV12] {
        // SAFETY: COM objects are reference counted by their wrappers.
        match unsafe { open(&moniker, subtype) } {
            Ok(g) => {
                graph = Some(g);
                break;
            }
            Err(e) => problem = e,
        }
    }
    let graph = graph.ok_or(problem)?;
    let (w, h) = (graph.width, graph.height);
    let format = if graph.subtype == MEDIASUBTYPE_RGB24 { "RGB" } else if graph.subtype == MEDIASUBTYPE_YUY2 { "YUY2" } else { "NV12" };
    secpar_client::connlog::note("cam", "client", &format!("opened {name} through DirectShow: {w}x{h} {format}"), 0);
    let mut raw = vec![0u8; frame_bytes(graph.subtype, w, h)];
    let mut rgb = vec![0u8; w * 3 * h];
    let started = Instant::now();
    let (mut number, mut sent_any) = (0u32, false);
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(super::MIN_GAP);
        let mut bytes = raw.len() as i32;
        // SAFETY: the grabber writes at most `bytes`, the buffer's own length.
        let result = unsafe { graph.grabber.GetCurrentBuffer(&mut bytes, raw.as_mut_ptr().cast()) };
        if result == NOT_YET {
            if !sent_any && started.elapsed() > Duration::from_secs(10) {
                return Err("The camera sent no picture".into());
            }
            continue;
        }
        if result.is_err() {
            return Err("The camera stopped".into());
        }
        if (bytes as usize) < raw.len() {
            continue;
        }
        to_rgb(graph.subtype, w, h, graph.top_down, &raw, &mut rgb);
        let Some(picture) = super::fit(w as i32, h as i32, w * 3, &rgb) else { continue };
        if !sent_any {
            secpar_client::connlog::note("cam", "client", "first picture", 0);
            sent_any = true;
        }
        let packet = super::encode(started.elapsed().as_micros() as u64, picture.as_raw())?;
        match feed.try_send((number, packet)) {
            Ok(()) => number = number.wrapping_add(1),
            Err(mpsc::error::TrySendError::Full(_)) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_grabbed_format_turns_into_the_same_rgb() {
        let (w, h) = (4, 2);
        // Mid grey in each format.
        let rgb24 = vec![128u8; frame_bytes(MEDIASUBTYPE_RGB24, w, h)];
        let yuy2: Vec<u8> = (0..w * h).flat_map(|_| [126u8, 128]).collect();
        let nv12: Vec<u8> = std::iter::repeat_n(126u8, w * h).chain(std::iter::repeat_n(128u8, w * h / 2)).collect();
        for (subtype, raw) in [(MEDIASUBTYPE_RGB24, rgb24), (MEDIASUBTYPE_YUY2, yuy2), (MEDIASUBTYPE_NV12, nv12)] {
            assert_eq!(raw.len(), frame_bytes(subtype, w, h));
            let mut out = vec![0u8; w * 3 * h];
            to_rgb(subtype, w, h, false, &raw, &mut out);
            assert!(out.iter().all(|v| (125..=131).contains(v)), "{subtype:?} gave {out:?}");
        }
    }
}
