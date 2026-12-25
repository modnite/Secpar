use super::*;
use crate::gpu::{self, Shared};
use crate::picture::Picture;
use openh264::{encoder::Encoder, formats::{RgbSliceU8, YUVBuffer}};

fn rgba(f: impl Fn(usize) -> [u8; 3]) -> Vec<u8> {
    (0..256 * 144).flat_map(|i| { let [r, g, b] = f(i); [r, g, b, 255] }).collect()
}

#[test]
fn the_check_needs_colour_and_detail_before_it_vouches_for_a_driver() {
    let busy = rgba(|i| if i % 8 < 4 { [220, 40, 30] } else { [20, 160, 200] });
    assert_eq!(compare(&busy, &busy), Match::Same);
    let swapped = rgba(|i| if i % 8 < 4 { [30, 40, 220] } else { [200, 160, 20] });
    assert!(matches!(compare(&busy, &swapped), Match::Different(share) if share > 0.9));
    let shifted = rgba(|i| if (i + 2) % 8 < 4 { [220, 40, 30] } else { [20, 160, 200] });
    assert!(matches!(compare(&busy, &shifted), Match::Different(_)));
    let grey = rgba(|i| if i % 8 < 4 { [40; 3] } else { [200; 3] });
    assert_eq!(compare(&grey, &grey), Match::Plain, "grey text would hide swapped colours");
    let blank = rgba(|_| [200, 20, 20]);
    assert_eq!(compare(&blank, &blank), Match::Plain, "one colour would hide a wrong layout");
}

/// Coloured blocks that move with `n`, encoded. 636x358 isn't a multiple of 16, so the decoder pads it.
const SIZE: [usize; 2] = [636, 358];
fn stream(frames: usize) -> Vec<Vec<u8>> {
    let [w, h] = SIZE;
    let mut encoder = Encoder::new().unwrap();
    (0..frames).map(|n| {
        let rgb: Vec<u8> = (0..w * h).flat_map(|i| {
            let (x, y) = (i % w + n * 6, i / w);
            [[210, 40, 40], [40, 190, 60], [40, 70, 220], [230, 220, 40], [240, 240, 240], [20, 20, 20], [30, 200, 210]][(x / 24 + y / 18 * 3) % 7]
        }).collect();
        encoder.encode(&YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb, (w, h)))).unwrap().to_vec()
    }).collect()
}

/// Draws every decoded picture as the window does and compares each with its own copy.
fn draw_all(gl: Arc<glow::Context>, pictures: Vec<Picture>) {
    let mut shared = Shared::default();
    assert!(pictures.iter().all(|p| p.gpu.is_some()), "the decoder copied its pictures");
    for (n, picture) in pictures.into_iter().enumerate() {
        let copy = picture.gpu.as_ref().unwrap().copy().unwrap();
        assert_eq!(copy.size, SIZE);
        let mut window = |picture: Picture| {
            shared.pending = Some(picture);
            // SAFETY: the test's context is current.
            unsafe { offscreen(&gl, || gpu::draw(&mut shared, &gl)) }.unwrap()
        };
        let direct = window(picture);
        assert!(gpu::interop_usable(), "picture {n} fell back to a copy");
        assert_eq!(compare(&window(copy), &direct), Match::Same, "picture {n}");
    }
    let surfaces = shared.gl.unwrap().surfaces.unwrap();
    assert!(surfaces.proved && surfaces.seen >= 5, "{} pictures", surfaces.seen);
    // SAFETY: as above.
    assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
}

/// On a computer with a VA-API driver: `cargo test --lib surfaces -- --ignored`
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a VA-API driver and /dev/dri"]
fn vaapi_pictures_are_drawn_where_they_were_decoded() {
    let gl = headless();
    supported().expect("EGL can import DMA-BUFs");
    gpu::SHADER.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut decoder = crate::video::linux_hardware("vah264dec");
    let pictures = Arc::new(std::sync::Mutex::new(Vec::new()));
    let out = pictures.clone();
    decoder.enable_async_output(move |_, _, picture| out.lock().unwrap().push(picture), || {});
    for (n, packet) in stream(12).iter().enumerate() {
        decoder.decode_timed(packet, n as u64 * 16_667, 60, 0, false).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let pictures = std::mem::take(&mut *pictures.lock().unwrap());
    assert!(pictures.len() >= 8, "{} pictures", pictures.len());
    draw_all(gl, pictures);
}

/// A context without a window (EGL_MESA_platform_surfaceless).
#[cfg(target_os = "linux")]
fn headless() -> Arc<glow::Context> {
    use crate::video::linux_surface::{open, symbol};
    use std::ffi::{c_char, c_void, CString};
    // SAFETY: EGL 1.5 names, signatures and constants.
    unsafe {
        let egl = open(c"libEGL.so.1").unwrap();
        let platform: unsafe extern "C" fn(u32, *mut c_void, *const isize) -> *mut c_void = symbol(egl, c"eglGetPlatformDisplay").unwrap();
        let initialize: unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32 = symbol(egl, c"eglInitialize").unwrap();
        let bind: unsafe extern "C" fn(u32) -> u32 = symbol(egl, c"eglBindAPI").unwrap();
        let create: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void = symbol(egl, c"eglCreateContext").unwrap();
        let current: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32 = symbol(egl, c"eglMakeCurrent").unwrap();
        let address: unsafe extern "C" fn(*const c_char) -> *mut c_void = symbol(egl, c"eglGetProcAddress").unwrap();
        let none = std::ptr::null_mut();
        let display = platform(0x31DD, none, std::ptr::null());
        assert_eq!(initialize(display, &mut 0, &mut 0), 1);
        assert_eq!(bind(0x30A2), 1);
        let context = create(display, none, none, [0x3098, 3, 0x30FB, 3, 0x3038].as_ptr());
        assert!(!context.is_null());
        assert_eq!(current(display, none, none, context), 1);
        let gl = glow::Context::from_loader_function(|name| address(CString::new(name).unwrap().as_ptr()));
        eprintln!("{}", gl.get_parameter_string(glow::RENDERER));
        Arc::new(gl)
    }
}

/// VideoToolbox decodes in software on a Mac without a media engine, and still hands out IOSurfaces.
#[cfg(target_os = "macos")]
#[test]
fn videotoolbox_pictures_are_drawn_where_they_were_decoded() {
    let gl = headless();
    supported().unwrap();
    gpu::SHADER.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut decoder = crate::video::mac_hardware();
    let pictures: Vec<Picture> = stream(8).iter()
        .filter_map(|packet| decoder.decode(secpar_stream::frame::Codec::H264, packet).ok().flatten()).collect();
    assert!(pictures.len() >= 6, "{} pictures", pictures.len());
    if gpu::metal::available() {
        // The same picture through Metal, compared with its copy through OpenGL.
        let copy = pictures[0].gpu.as_ref().unwrap().copy().unwrap();
        let mut shared = Shared { pending: Some(copy), ..Default::default() };
        // SAFETY: the test's context is current.
        let expected = unsafe { offscreen(&gl, || gpu::draw(&mut shared, &gl)) }.unwrap();
        let drawn = gpu::metal::offscreen(&pictures[0], CHECK.map(|side| side as usize));
        assert_eq!(compare(&expected, &drawn), Match::Same, "Metal draws another picture");
    } else { eprintln!("no Metal here"); }
    draw_all(gl, pictures);
}

#[cfg(target_os = "macos")]
fn headless() -> Arc<glow::Context> {
    use std::ffi::{c_char, c_void, CString};
    extern "C" {
        fn CGLChoosePixelFormat(attributes: *const u32, format: *mut *mut c_void, count: *mut i32) -> i32;
        fn CGLCreateContext(format: *mut c_void, share: *mut c_void, context: *mut *mut c_void) -> i32;
        fn CGLSetCurrentContext(context: *mut c_void) -> i32;
    }
    // SAFETY: CGL's own constants: a 3.2 core context on any renderer, offline ones included.
    unsafe {
        let (mut format, mut context, mut count) = (std::ptr::null_mut(), std::ptr::null_mut(), 0);
        assert_eq!(CGLChoosePixelFormat([99, 0x3200, 96, 0].as_ptr(), &mut format, &mut count), 0);
        assert!(!format.is_null(), "no OpenGL 3.2 renderer");
        assert_eq!(CGLCreateContext(format, std::ptr::null_mut(), &mut context), 0);
        assert_eq!(CGLSetCurrentContext(context), 0);
        let gl = glow::Context::from_loader_function(|name| {
            libc::dlsym(libc::RTLD_DEFAULT, CString::new(name).unwrap().as_ptr().cast::<c_char>()).cast_const()
        });
        eprintln!("{}", gl.get_parameter_string(glow::RENDERER));
        Arc::new(gl)
    }
}
