//! The video through Metal on a Mac, in a layer under the window's own OpenGL drawing, which leaves
//! the picture's place clear. Off by default (Settings, Drawing): only a real Mac can tell whether it is
//! better, and `report` gives the log what is needed for that. Metal says when a picture was really
//! shown; OpenGL can't.
use crate::video::GpuFrame;
use block2::RcBlock;
use eframe::{egui, glow::{self, HasContext}};
use objc2::{class, msg_send, rc::{autoreleasepool, Retained}, runtime::{AnyObject, Bool}, sel, Encode, Encoding, RefEncode};
use std::{ffi::c_void, sync::{atomic::{AtomicBool, Ordering::Relaxed}, Mutex}, time::Instant};

type Object = Retained<AnyObject>;
const NIL: *mut AnyObject = std::ptr::null_mut();

static WANTED: AtomicBool = AtomicBool::new(false);
static BROKEN: AtomicBool = AtomicBool::new(false);
pub fn want(on: bool) { WANTED.store(on, Relaxed); }
pub fn wanted() -> bool { WANTED.load(Relaxed) && !BROKEN.load(Relaxed) }
fn broken(why: &str) {
    if BROKEN.swap(true, Relaxed) { return; }
    eprintln!("secpar: Metal can't draw the video, using OpenGL: {why}");
    secpar_client::connlog::note("video", "drawing", &format!("Metal failed, using OpenGL: {why}"), 0);
}

#[link(name = "Metal", kind = "framework")]
extern "C" { fn MTLCreateSystemDefaultDevice() -> *mut AnyObject; }
#[link(name = "QuartzCore", kind = "framework")]
extern "C" { fn CACurrentMediaTime() -> f64; }

#[repr(C)]
struct IoSurface([u8; 0]);
// SAFETY: IOSurfaceRef points to this struct.
unsafe impl RefEncode for IoSurface { const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__IOSurface", &[])); }
#[repr(C)]
#[derive(Clone, Copy)]
struct Point { x: f64, y: f64 }
#[repr(C)]
#[derive(Clone, Copy)]
struct Size { width: f64, height: f64 }
#[repr(C)]
#[derive(Clone, Copy)]
struct Rect { at: Point, size: Size }
const F: Encoding = f64::ENCODING;
// SAFETY: Core Graphics' own layouts.
unsafe impl Encode for Point { const ENCODING: Encoding = Encoding::Struct("CGPoint", &[F, F]); }
unsafe impl Encode for Size { const ENCODING: Encoding = Encoding::Struct("CGSize", &[F, F]); }
unsafe impl Encode for Rect { const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]); }

/// Limited-range BT.709 as in the OpenGL shader, with the picture's own size inside a padded surface.
const SHADER: &str = "
#include <metal_stdlib>
using namespace metal;
struct Corner { float4 position [[position]]; float2 at; };
struct Shape { float2 shown; float full; float unused; };
vertex Corner corner(uint n [[vertex_id]]) {
    float2 c = float2(n == 1 ? 3.0 : -1.0, n == 2 ? 3.0 : -1.0);
    return { float4(c, 0.0, 1.0), float2((c.x + 1.0) * 0.5, 1.0 - (c.y + 1.0) * 0.5) };
}
// One pixel of a packed 4:4:4 picture (picture.rs): Y, Cb, Cr.
static float3 whole(texture2d<float> luma, texture2d<float> chroma, int2 p, int2 shown) {
    p = clamp(p, int2(0), shown - 1);
    float2 cr = chroma.read(uint2(p.x / 2, p.y)).rg;
    return float3(luma.read(uint2(p)).r, luma.read(uint2(p.x, p.y + shown.y)).r, p.x % 2 == 0 ? cr.r : cr.g);
}
fragment float4 picture(Corner in [[stage_in]], texture2d<float> luma [[texture(0)]], texture2d<float> chroma [[texture(1)]],
                        constant Shape &shape [[buffer(0)]]) {
    constexpr sampler smooth(coord::pixel, filter::linear, address::clamp_to_edge);
    float2 p = in.at * shape.shown;
    float3 s;
    if (shape.full > 0.5) {
        float2 f = p - 0.5;
        int2 i = int2(floor(f)), size = int2(shape.shown);
        float2 t = f - floor(f);
        s = mix(mix(whole(luma, chroma, i, size), whole(luma, chroma, i + int2(1, 0), size), t.x),
                mix(whole(luma, chroma, i + int2(0, 1), size), whole(luma, chroma, i + int2(1, 1), size), t.x), t.y);
    } else {
        float2 edge = shape.shown;
        s.x = luma.sample(smooth, clamp(p, 0.5, edge - 0.5)).r;
        s.yz = chroma.sample(smooth, clamp(p * 0.5, 0.5, edge * 0.5 - 0.5)).rg;
    }
    float y = 1.164383 * (s.x - 0.0627451);
    float2 c = s.yz - 0.5019608;
    return float4(y + 1.792741 * c.y, y - 0.213249 * c.x - 0.532909 * c.y, y + 2.112402 * c.x, 1.0);
}";

const R8: usize = 10;
const RG8: usize = 30;
const BGRA8: usize = 80;

fn string(text: &str) -> Object {
    let text = std::ffi::CString::new(text).unwrap_or_default();
    // SAFETY: a null-terminated UTF-8 string, which is copied.
    unsafe { msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()] }
}

/// One decoded picture as the shader takes it.
#[derive(Clone)]
struct Shown { frame: GpuFrame, size: [usize; 2], full: bool }

struct Metal { device: Object, queue: Object, pipeline: Object }
impl Metal {
    fn new() -> Result<Self, String> {
        // SAFETY: Metal calls as documented; every result that may be nil is checked.
        unsafe {
            let device = Retained::from_raw(MTLCreateSystemDefaultDevice()).ok_or("no Metal device")?;
            let queue: Option<Object> = msg_send![&device, newCommandQueue];
            let mut error = NIL;
            let library: Option<Object> = msg_send![&device, newLibraryWithSource: &*string(SHADER), options: NIL, error: &mut error];
            let library = library.ok_or_else(|| format!("the shader was refused: {}", describe(error)))?;
            let descriptor: Object = msg_send![class!(MTLRenderPipelineDescriptor), new];
            for (stage, name) in [(sel!(setVertexFunction:), "corner"), (sel!(setFragmentFunction:), "picture")] {
                let function: Option<Object> = msg_send![&library, newFunctionWithName: &*string(name)];
                let function = function.ok_or("a shader function is missing")?;
                if stage == sel!(setVertexFunction:) { let _: () = msg_send![&descriptor, setVertexFunction: &*function]; }
                else { let _: () = msg_send![&descriptor, setFragmentFunction: &*function]; }
            }
            let colours: Object = msg_send![&descriptor, colorAttachments];
            let colour: Object = msg_send![&colours, objectAtIndexedSubscript: 0usize];
            let _: () = msg_send![&colour, setPixelFormat: BGRA8];
            let pipeline: Option<Object> = msg_send![&device, newRenderPipelineStateWithDescriptor: &*descriptor, error: &mut error];
            Ok(Self { queue: queue.ok_or("no command queue")?, pipeline: pipeline.ok_or_else(|| format!("no pipeline: {}", describe(error)))?, device })
        }
    }

    /// Draws `shown` over all of `target` and returns the command buffer, not yet committed.
    unsafe fn encode(&self, shown: &Shown, target: &AnyObject) -> Result<Object, String> {
        let buffer: Option<Object> = msg_send![&self.queue, commandBuffer];
        let buffer = buffer.ok_or("no command buffer")?;
        let pass: Object = msg_send![class!(MTLRenderPassDescriptor), renderPassDescriptor];
        let colours: Object = msg_send![&pass, colorAttachments];
        let colour: Object = msg_send![&colours, objectAtIndexedSubscript: 0usize];
        let _: () = msg_send![&colour, setTexture: target];
        let _: () = msg_send![&colour, setLoadAction: 0usize]; // don't care: all of it is drawn
        let _: () = msg_send![&colour, setStoreAction: 1usize];
        let encoder: Option<Object> = msg_send![&buffer, renderCommandEncoderWithDescriptor: &*pass];
        let encoder = encoder.ok_or("no encoder")?;
        let mut textures = Vec::with_capacity(2);
        for (plane, ([w, h], format)) in shown.frame.plane_sizes().into_iter().zip([R8, RG8]).enumerate() {
            let descriptor: Object = msg_send![class!(MTLTextureDescriptor), texture2DDescriptorWithPixelFormat: format, width: w as usize, height: h as usize, mipmapped: Bool::NO];
            let texture: Option<Object> = msg_send![&self.device, newTextureWithDescriptor: &*descriptor, iosurface: shown.frame.io_surface().cast::<IoSurface>(), plane: plane];
            textures.extend(texture);
        }
        if textures.len() == 2 {
            let _: () = msg_send![&encoder, setRenderPipelineState: &*self.pipeline];
            for (at, texture) in textures.iter().enumerate() { let _: () = msg_send![&encoder, setFragmentTexture: &**texture, atIndex: at]; }
            let height = if shown.full { shown.size[1] / 2 } else { shown.size[1] };
            let shape = [shown.size[0] as f32, height as f32, f32::from(shown.full), 0.];
            let _: () = msg_send![&encoder, setFragmentBytes: shape.as_ptr().cast::<c_void>(), length: std::mem::size_of_val(&shape), atIndex: 0usize];
            let _: () = msg_send![&encoder, drawPrimitives: 3usize, vertexStart: 0usize, vertexCount: 3usize];
        }
        let _: () = msg_send![&encoder, endEncoding];
        if textures.len() != 2 { return Err("the decoder's picture can't be read".into()); }
        // The decoder may not write into the picture again before it has been drawn.
        let held = shown.frame.clone();
        let done = RcBlock::new(move |_: *mut AnyObject| { let _ = &held; });
        let _: () = msg_send![&buffer, addCompletedHandler: &*done];
        Ok(buffer)
    }
}
unsafe fn describe(error: *mut AnyObject) -> String {
    if error.is_null() { return "no reason given".into(); }
    let text: *mut AnyObject = msg_send![error, localizedDescription];
    if text.is_null() { return "no reason given".into(); }
    let bytes: *const std::ffi::c_char = msg_send![text, UTF8String];
    if bytes.is_null() { "no reason given".into() } else { std::ffi::CStr::from_ptr(bytes).to_string_lossy().into_owned() }
}

/// The layer in the window. Main thread only, like everything that draws.
pub struct Painter { metal: Metal, view: Object, layer: Object, shown: Option<Shown>, size: [i32; 2], visible: bool, empty: u8 }
// SAFETY: it sits in the window's shared state, which only the main thread draws with, clears and drops.
unsafe impl Send for Painter {}
impl Painter {
    /// SAFETY: on the main thread, with the window's OpenGL context current.
    unsafe fn new() -> Result<Self, String> {
        let metal = Metal::new()?;
        let layer: Object = msg_send![class!(CAMetalLayer), new];
        let _: () = msg_send![&layer, setDevice: &*metal.device];
        let _: () = msg_send![&layer, setPixelFormat: BGRA8];
        let _: () = msg_send![&layer, setFramebufferOnly: Bool::YES];
        let _: () = msg_send![&layer, setOpaque: Bool::YES];
        let view: Object = msg_send![class!(NSView), new];
        let root: Object = msg_send![class!(CALayer), new];
        let _: () = msg_send![&view, setLayer: &*root];
        let _: () = msg_send![&view, setWantsLayer: Bool::YES];
        let _: () = msg_send![&view, setAutoresizingMask: 2usize | 16]; // width and height
        let _: () = msg_send![&root, addSublayer: &*layer];
        Ok(Self { metal, view, layer, shown: None, size: [0, 0], visible: false, empty: 0 })
    }
    /// The window's view, under which ours goes.
    unsafe fn window_view() -> Option<Object> {
        let context: *mut AnyObject = msg_send![class!(NSOpenGLContext), currentContext];
        if context.is_null() { return None; }
        msg_send![context, view]
    }
    unsafe fn clear_window(clear: bool) {
        let context: *mut AnyObject = msg_send![class!(NSOpenGLContext), currentContext];
        let opacity = i32::from(!clear);
        // NSOpenGLContextParameterSurfaceOpacity
        if !context.is_null() { let _: () = msg_send![context, setValues: &opacity as *const i32, forParameter: 236isize]; }
    }
    pub fn hide(&mut self) {
        self.shown = None;
        if !std::mem::take(&mut self.visible) { return; }
        // SAFETY: main thread; the view may be in no window by now.
        unsafe {
            let _: () = msg_send![&self.view, removeFromSuperview];
            Self::clear_window(false);
        }
        secpar_client::connlog::note("video", "drawing", "OpenGL", 0);
    }
    /// SAFETY: as for `new`.
    unsafe fn paint(&mut self, gl: &glow::Context, info: &egui::PaintCallbackInfo, new: bool) -> Result<(), String> {
        let place = info.viewport_in_pixels();
        if place.width_px <= 0 || place.height_px <= 0 { return Ok(()); }
        let Some(shown) = self.shown.clone() else { return Ok(()) };
        let window = Self::window_view().ok_or("no window")?;
        let frame: Rect = msg_send![&window, frame];
        if frame.size.width <= 0. { return Ok(()); }
        // Pixels to the point: the size drawn may be the half one (mac_half.rs).
        let scale = (info.screen_size_px[0] as f64 / frame.size.width).max(0.5);
        let size = [place.width_px, place.height_px];
        let transaction = class!(CATransaction);
        let _: () = msg_send![transaction, begin];
        let _: () = msg_send![transaction, setDisableActions: Bool::YES];
        if !self.visible {
            let parent: Option<Object> = msg_send![&window, superview];
            if let Some(parent) = &parent {
                let _: () = msg_send![&self.view, setFrame: frame];
                let _: () = msg_send![parent, addSubview: &*self.view, positioned: -1isize, relativeTo: &*window];
                self.visible = true;
                Self::clear_window(true);
                secpar_client::connlog::note("video", "drawing", "Metal", 0);
            }
        }
        let at = Rect { at: Point { x: place.left_px as f64 / scale, y: place.from_bottom_px as f64 / scale }, size: Size { width: size[0] as f64 / scale, height: size[1] as f64 / scale } };
        let _: () = msg_send![&self.layer, setFrame: at];
        let resized = size != self.size;
        if resized {
            let _: () = msg_send![&self.layer, setContentsScale: scale];
            let _: () = msg_send![&self.layer, setDrawableSize: Size { width: size[0] as f64, height: size[1] as f64 }];
            self.size = size;
        }
        let _: () = msg_send![transaction, commit];
        if !self.visible { return Err("no place in the window".into()); }
        // The OpenGL picture lets this one through.
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(place.left_px, place.from_bottom_px, size[0], size[1]);
        gl.clear_color(0., 0., 0., 0.);
        gl.clear(glow::COLOR_BUFFER_BIT);
        if !new && !resized { return Ok(()); }

        let drawable: Option<Object> = msg_send![&self.layer, nextDrawable];
        let Some(drawable) = drawable else {
            self.empty += 1;
            return if self.empty >= 3 { Err("no drawables".into()) } else { Ok(()) };
        };
        self.empty = 0;
        let target: Object = msg_send![&drawable, texture];
        let buffer = self.metal.encode(&shown, &target)?;
        let known: Bool = msg_send![&drawable, respondsToSelector: sel!(addPresentedHandler:)];
        if new && known.as_bool() {
            let began = CACurrentMediaTime();
            let presented = RcBlock::new(move |drawable: *mut AnyObject| {
                let at: f64 = msg_send![drawable, presentedTime];
                TIMES.lock().unwrap().presented(began, at);
            });
            let _: () = msg_send![&drawable, addPresentedHandler: &*presented];
        }
        let _: () = msg_send![&buffer, presentDrawable: &*drawable];
        let _: () = msg_send![&buffer, commit];
        Ok(())
    }
}

/// Draws with Metal when that is wanted and possible. False leaves the picture to OpenGL.
pub fn draw(shared: &mut super::Shared, gl: &glow::Context, info: &egui::PaintCallbackInfo) -> bool {
    let new = match &shared.pending {
        Some(picture) => picture.gpu.is_some(),
        None => shared.metal.as_ref().is_some_and(|m| m.shown.is_some()),
    };
    if !wanted() || !new {
        if let Some(metal) = &mut shared.metal { metal.hide(); }
        return false;
    }
    autoreleasepool(|_| {
        if shared.metal.is_none() {
            // SAFETY: egui's paint callbacks run on the main thread with the context current.
            match unsafe { Painter::new() } {
                Ok(metal) => shared.metal = Some(metal),
                Err(why) => { broken(&why); return false; }
            }
        }
        let metal = shared.metal.as_mut().unwrap();
        // Left in place until it is drawn: when Metal fails, OpenGL shows it.
        let picture = shared.pending.as_ref().and_then(|p| Some((Shown { frame: p.gpu.clone()?, size: p.size, full: p.packed }, p.decoded)));
        let decoded: Option<Option<Instant>> = picture.as_ref().map(|(_, at)| *at);
        if let Some((shown, _)) = picture { metal.shown = Some(shown); }
        // SAFETY: as above.
        if let Err(why) = unsafe { metal.paint(gl, info, decoded.is_some()) } {
            broken(&why);
            metal.hide();
            return false;
        }
        if let Some(decoded) = decoded {
            shared.pending = None;
            secpar_stream::timing::mark(secpar_stream::timing::Stage::Draw);
            if let Some(at) = decoded { crate::delay::drawn(at.elapsed()); }
        }
        true
    })
}

static TIMES: Mutex<super::presented::Times> = Mutex::new(super::presented::Times::new());
/// For the log: which way the video is drawn, and what Metal says about it.
pub fn report() -> String {
    match TIMES.lock().unwrap().report() {
        Some(text) => format!("drawn with Metal, {text}"),
        None => "drawn with OpenGL".into(),
    }
}

#[cfg(test)]
pub fn offscreen(picture: &crate::picture::Picture, [w, h]: [usize; 2]) -> Vec<u8> {
    #[repr(C)]
    struct Region { origin: [usize; 3], size: [usize; 3] }
    const Q: Encoding = usize::ENCODING;
    // SAFETY: MTLRegion's layout.
    unsafe impl Encode for Region { const ENCODING: Encoding = Encoding::Struct("?", &[Encoding::Struct("?", &[Q, Q, Q]), Encoding::Struct("?", &[Q, Q, Q])]); }
    let metal = Metal::new().unwrap();
    // SAFETY: a texture of the test's own, read after the drawing is finished.
    autoreleasepool(|_| unsafe {
        let descriptor: Object = msg_send![class!(MTLTextureDescriptor), texture2DDescriptorWithPixelFormat: BGRA8, width: w, height: h, mipmapped: Bool::NO];
        let _: () = msg_send![&descriptor, setUsage: 4usize | 1];
        let target: Object = msg_send![&metal.device, newTextureWithDescriptor: &*descriptor];
        let shown = Shown { frame: picture.gpu.clone().unwrap(), size: picture.size, full: picture.packed };
        let buffer = metal.encode(&shown, &target).unwrap();
        // On a Mac with its own graphics memory the texture has to be brought back first.
        let managed: usize = msg_send![&target, storageMode];
        if managed == 1 {
            let blit: Object = msg_send![&buffer, blitCommandEncoder];
            let _: () = msg_send![&blit, synchronizeResource: &*target];
            let _: () = msg_send![&blit, endEncoding];
        }
        let _: () = msg_send![&buffer, commit];
        let _: () = msg_send![&buffer, waitUntilCompleted];
        let mut pixels = vec![0u8; w * h * 4];
        let _: () = msg_send![&target, getBytes: pixels.as_mut_ptr().cast::<c_void>(), bytesPerRow: w * 4, fromRegion: Region { origin: [0; 3], size: [w, h, 1] }, mipmapLevel: 0usize];
        // As OpenGL reads it: RGBA from the bottom row up.
        pixels.chunks(w * 4).rev().flat_map(|row| row.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]])).collect()
    })
}

/// Whether this Mac has Metal at all.
#[cfg(test)]
pub fn available() -> bool {
    // SAFETY: a plain query.
    unsafe { Retained::from_raw(MTLCreateSystemDefaultDevice()).is_some() }
}
