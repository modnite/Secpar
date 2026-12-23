//! A decoded picture left in the VA-API surface it was decoded into. The window imports the surface's
//! two planes as OpenGL textures (gpu/surfaces.rs), so nothing passes through system memory.
//!
//! libva and GStreamer's VA library are opened when they are needed: a computer without them still
//! starts Secpar and decodes the way it did before.
use crate::picture::Picture;
use gstreamer as gst;
use gstreamer_video::VideoInfo;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::OnceLock;

/// One plane of a surface, as a DMA-BUF.
pub struct Plane {
    pub fd: OwnedFd,
    pub fourcc: u32,
    pub offset: u32,
    pub pitch: u32,
    pub modifier: u64,
    /// The plane's size in texels, padding included.
    pub size: [u32; 2],
}

pub struct Surface {
    pub size: [usize; 2],
    pub planes: [Plane; 2],
    /// Keeps the surface out of the decoder's hands while it is on screen.
    sample: gst::Sample,
}

impl Surface {
    /// The picture in system memory, for the check at the start and when drawing fails.
    pub fn copy(&self) -> Option<Picture> {
        super::picture(&self.sample).ok()
    }

    pub fn take(sample: &gst::Sample) -> Result<Self, String> {
        let info = sample.caps().and_then(|caps| VideoInfo::from_caps(caps).ok()).ok_or("no video caps")?;
        let size = [info.width() as usize, info.height() as usize];
        if !crate::picture::valid(size[0], size[1]) {
            return Err(format!("{}x{} is out of range", size[0], size[1]));
        }
        let buffer = sample.buffer().ok_or("empty sample")?;
        let libs = libs().ok_or("libva is missing")?;
        let mut descriptor = Descriptor::default();
        // SAFETY: the buffer holds VA memory (the pipeline's caps ask for it), and the calls come from
        // the libraries that made it. The descriptor has the layout of VADRMPRIMESurfaceDescriptor.
        unsafe {
            let buffer: *mut gst::ffi::GstBuffer = buffer.as_mut_ptr();
            let surface = (libs.surface)(buffer);
            let owner = (libs.owner)(buffer);
            if surface == NO_SURFACE || owner.is_null() {
                return Err("the picture isn't in VA memory".into());
            }
            let display = (libs.display)(owner);
            let status = (libs.sync)(display, surface);
            if status != 0 {
                return Err(format!("vaSyncSurface {status}"));
            }
            let status = (libs.export)(display, surface, DRM_PRIME_2, READ_ONLY | SEPARATE_LAYERS, (&raw mut descriptor).cast());
            if status != 0 {
                return Err(format!("vaExportSurfaceHandle {status}"));
            }
        }
        let planes = descriptor.planes()?;
        if planes[0].size[0] < size[0] as u32 || planes[0].size[1] < size[1] as u32 {
            return Err("the surface is smaller than the picture".into());
        }
        Ok(Self { size, planes, sample: sample.clone() })
    }
}

/// Whether the libraries are here. The first picture shows whether the driver can export surfaces.
pub fn available() -> bool {
    libs().is_some()
}

const NO_SURFACE: u32 = u32::MAX;
const DRM_PRIME_2: u32 = 0x4000_0000;
const READ_ONLY: u32 = 1;
const SEPARATE_LAYERS: u32 = 4;
const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}
pub const R8: u32 = fourcc(b"R8  ");
pub const GR88: u32 = fourcc(b"GR88");

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Object {
    fd: c_int,
    size: u32,
    modifier: u64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Layer {
    format: u32,
    planes: u32,
    object: [u32; 4],
    offset: [u32; 4],
    pitch: [u32; 4],
}
/// VADRMPRIMESurfaceDescriptor (va_drmcommon.h).
#[repr(C)]
#[derive(Default)]
struct Descriptor {
    fourcc: u32,
    width: u32,
    height: u32,
    object_count: u32,
    objects: [Object; 4],
    layer_count: u32,
    layers: [Layer; 4],
}

impl Descriptor {
    /// Takes over the exported file handles, whatever comes of them.
    fn planes(&self) -> Result<[Plane; 2], String> {
        let objects = &self.objects[..(self.object_count as usize).min(4)];
        // SAFETY: vaExportSurfaceHandle gives the caller these handles to close.
        let handles: Vec<OwnedFd> = objects.iter().filter(|o| o.fd >= 0).map(|o| unsafe { OwnedFd::from_raw_fd(o.fd) }).collect();
        if self.fourcc != fourcc(b"NV12") || self.layer_count != 2 || handles.len() != objects.len() {
            return Err(format!("unexpected surface: format {:08x}, {} layers", self.fourcc, self.layer_count));
        }
        let plane = |i: usize, format: u32, size: [u32; 2]| {
            let layer = &self.layers[i];
            let object = layer.object[0] as usize;
            // More than one memory plane means a compressed surface, which needs its extra planes too.
            if layer.format != format || layer.planes != 1 || object >= handles.len() {
                return Err(format!("unexpected plane {i}: format {:08x} in {} parts", layer.format, layer.planes));
            }
            Ok(Plane {
                fd: handles[object].try_clone().map_err(|e| e.to_string())?,
                fourcc: format,
                offset: layer.offset[0],
                pitch: layer.pitch[0],
                modifier: objects[object].modifier,
                size,
            })
        };
        Ok([plane(0, R8, [self.width, self.height])?, plane(1, GR88, [self.width.div_ceil(2), self.height.div_ceil(2)])?])
    }
}

struct Libs {
    surface: unsafe extern "C" fn(*mut gst::ffi::GstBuffer) -> u32,
    owner: unsafe extern "C" fn(*mut gst::ffi::GstBuffer) -> *mut c_void,
    display: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    sync: unsafe extern "C" fn(*mut c_void, u32) -> c_int,
    export: unsafe extern "C" fn(*mut c_void, u32, u32, u32, *mut c_void) -> c_int,
}

fn libs() -> Option<&'static Libs> {
    static LIBS: OnceLock<Option<Libs>> = OnceLock::new();
    LIBS.get_or_init(|| {
        // SAFETY: the names and signatures are those of gst/va/gstva.h and va/va.h.
        unsafe {
            let va = open(c"libva.so.2")?;
            let gst_va = open(c"libgstva-1.0.so.0")?;
            Some(Libs {
                surface: symbol(gst_va, c"gst_va_buffer_get_surface")?,
                owner: symbol(gst_va, c"gst_va_buffer_peek_display")?,
                display: symbol(gst_va, c"gst_va_display_get_va_dpy")?,
                sync: symbol(va, c"vaSyncSurface")?,
                export: symbol(va, c"vaExportSurfaceHandle")?,
            })
        }
    }).as_ref()
}

/// Opens a shared library for the rest of the program's life.
pub unsafe fn open(name: &CStr) -> Option<*mut c_void> {
    let handle = libc::dlopen(name.as_ptr().cast::<c_char>(), libc::RTLD_NOW | libc::RTLD_LOCAL);
    (!handle.is_null()).then_some(handle)
}

/// `T` must be the function pointer type of `name`.
pub unsafe fn symbol<T: Copy>(library: *mut c_void, name: &CStr) -> Option<T> {
    let address = libc::dlsym(library, name.as_ptr().cast::<c_char>());
    (!address.is_null()).then(|| std::mem::transmute_copy(&address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_descriptor_matches_libva_and_odd_surfaces_are_refused() {
        // sizeof and offsets from va_drmcommon.h on a 64-bit system.
        assert_eq!(std::mem::size_of::<Descriptor>(), 312);
        assert_eq!(std::mem::offset_of!(Descriptor, objects), 16);
        assert_eq!(std::mem::offset_of!(Descriptor, layers), 84);
        let handle = || {
            use std::os::fd::IntoRawFd;
            std::fs::File::open("/dev/null").unwrap().into_raw_fd()
        };
        let surface = |parts: u32| {
            let mut d = Descriptor { fourcc: fourcc(b"NV12"), width: 1920, height: 1088, object_count: 1, layer_count: 2, ..Default::default() };
            d.objects[0] = Object { fd: handle(), size: 1, modifier: 7 };
            d.layers[0] = Layer { format: R8, planes: parts, pitch: [2048; 4], ..Default::default() };
            d.layers[1] = Layer { format: GR88, planes: 1, pitch: [2048; 4], offset: [4096; 4], ..Default::default() };
            d
        };
        let [luma, chroma] = surface(1).planes().unwrap();
        assert_eq!((luma.size, chroma.size), ([1920, 1088], [960, 544]));
        assert_eq!((chroma.offset, chroma.pitch, chroma.modifier), (4096, 2048, 7));
        assert!(surface(2).planes().is_err(), "a compressed surface has an extra plane");
        assert!(Descriptor::default().planes().is_err());
    }
}
