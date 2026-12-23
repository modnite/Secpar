//! Drawing the decoder's own pictures on Linux (VA-API surfaces) and macOS (IOSurfaces), without a trip
//! through system memory. Only `platform` differs between the two; the shader, the check and the way
//! back to copies are shared.
//!
//! Drivers differ, so the first pictures are drawn both ways and compared. When they differ, or an
//! import fails at any time, `give_up` sends every later picture through memory as before.
use super::Resources;
use crate::video::GpuFrame;
use eframe::egui_glow::ShaderVersion;
use eframe::glow::{self, HasContext};
use std::sync::Arc;

/// Pixels compared by the check: enough to show a wrong layout or colour, quick to read back.
const CHECK: [i32; 2] = [256, 144];
/// Pictures too plain to prove anything (a blank or grey screen) are compared this many times in a
/// row, then once in `CHECK_AGAIN` pictures until one has colour and detail.
const CHECK_FIRST: u32 = 30;
const CHECK_AGAIN: u32 = 60;

pub struct Surfaces {
    program: glow::Program,
    full_colour: Option<glow::UniformLocation>,
    shown: Option<glow::UniformLocation>,
    frame: Option<glow::UniformLocation>,
    scale: Option<glow::UniformLocation>,
    textures: [glow::Texture; 2],
    sizes: [[u32; 2]; 2],
    importer: platform::Importer,
    /// The picture on screen, then the one before it, which the card may still be reading.
    held: [Option<GpuFrame>; 2],
    proved: bool,
    seen: u32,
}

/// Whether this window's OpenGL can import decoded pictures at all.
pub fn supported() -> Result<(), String> {
    platform::Importer::new().map(|_| ())
}

impl Surfaces {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let importer = platform::Importer::new()?;
        let version = ShaderVersion::get(gl);
        let program = super::link(gl, version, &format!("{}{FRAGMENT}", platform::DEFINES))?;
        let uniform = |name| gl.get_uniform_location(program, name);
        let texture = || {
            let texture = gl.create_texture()?;
            gl.bind_texture(platform::TARGET, Some(texture));
            for (name, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(platform::TARGET, name, value as i32);
            }
            gl.bind_texture(platform::TARGET, None);
            Ok::<_, String>(texture)
        };
        Ok(Self {
            full_colour: uniform("full_colour"),
            shown: uniform("shown"),
            frame: uniform("frame"),
            scale: uniform("scale"),
            program,
            textures: [texture()?, texture()?],
            sizes: [[0; 2]; 2],
            importer,
            held: [None, None],
            proved: false,
            seen: 0,
        })
    }

    pub fn release(&mut self) {
        self.held = [None, None];
    }

    pub fn active(&self) -> bool {
        self.held[0].is_some()
    }

    unsafe fn import(&mut self, gl: &glow::Context, frame: GpuFrame) -> Result<(), String> {
        while gl.get_error() != glow::NO_ERROR {}
        self.sizes = self.importer.import(gl, &frame, self.textures)?;
        self.held[1] = self.held[0].replace(frame);
        Ok(())
    }

    /// Draws the held picture into the current viewport.
    pub unsafe fn draw(&self, gl: &glow::Context, vao: glow::VertexArray, size: [usize; 2], packed: bool) {
        let [w, h] = size.map(|n| n as i32);
        gl.use_program(Some(self.program));
        gl.uniform_1_i32(self.full_colour.as_ref(), packed as i32);
        gl.uniform_2_i32(self.shown.as_ref(), w, if packed { h / 2 } else { h });
        gl.uniform_2_i32(self.frame.as_ref(), w, h);
        let [l, c] = self.sizes.map(platform::scale);
        gl.uniform_4_f32(self.scale.as_ref(), l[0], l[1], c[0], c[1]);
        for (unit, texture) in [(glow::TEXTURE0, self.textures[0]), (glow::TEXTURE1, self.textures[1])] {
            gl.active_texture(unit);
            gl.bind_texture(platform::TARGET, Some(texture));
        }
        gl.bind_vertex_array(Some(vao));
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        gl.bind_vertex_array(None);
        for unit in [glow::TEXTURE1, glow::TEXTURE0] {
            gl.active_texture(unit);
            gl.bind_texture(platform::TARGET, None);
        }
    }
}

/// Makes `frame` the picture to draw. Returns false when a copy of it was uploaded instead.
pub unsafe fn take(gl: &Arc<glow::Context>, resources: &mut Resources, frame: GpuFrame, packed: bool) -> bool {
    match try_take(gl, resources, frame.clone(), packed) {
        Ok(()) => true,
        Err(reason) => {
            super::copy_from_now_on(&reason);
            if let Some(surfaces) = &mut resources.surfaces {
                surfaces.release();
            }
            if let Some(mut copy) = frame.copy() {
                copy.packed = packed;
                super::upload(gl, resources, &copy);
            }
            false
        }
    }
}

unsafe fn try_take(gl: &Arc<glow::Context>, resources: &mut Resources, frame: GpuFrame, packed: bool) -> Result<(), String> {
    // A picture that was already waiting when copying took over.
    if !super::interop_usable() {
        return Err("copying".into());
    }
    if resources.surfaces.is_none() {
        resources.surfaces = Some(Surfaces::new(gl)?);
    }
    let surfaces = resources.surfaces.as_mut().unwrap();
    surfaces.import(gl, frame.clone())?;
    surfaces.seen += 1;
    if surfaces.proved || (surfaces.seen > CHECK_FIRST && surfaces.seen % CHECK_AGAIN != 0) {
        return Ok(());
    }
    let mut copy = frame.copy().ok_or("the picture can't be copied for the check")?;
    copy.packed = packed;
    super::upload(gl, resources, &copy);
    let copied = offscreen(gl, || super::draw_uploaded(gl, resources))?;
    let surfaces = resources.surfaces.as_mut().unwrap();
    let direct = offscreen(gl, || {
        surfaces.draw(gl, resources.vao, copy.size, packed);
        Ok(())
    })?;
    match compare(&copied, &direct) {
        Match::Different(share) => Err(format!("the check failed, {:.0}% of the picture differs", share * 100.0)),
        Match::Plain => Ok(()),
        Match::Same => {
            surfaces.proved = true;
            secpar_client::connlog::note("video", "drawing", &format!("decoded pictures stay on the graphics card ({}), checked", platform::NAME), 0);
            Ok(())
        }
    }
}

#[derive(Debug, PartialEq)]
enum Match {
    Same,
    /// The same, but a picture this plain would hide a wrong layout or swapped colours.
    Plain,
    /// The share of pixels that differ.
    Different(f64),
}

fn compare(a: &[u8], b: &[u8]) -> Match {
    let pixels = (a.len() / 4).max(1);
    let differ = a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a, b)| (0..3).any(|i| a[i].abs_diff(b[i]) > 12)).count();
    // A few pixels on sharp edges may round differently.
    if a.len() != b.len() || differ * 100 > pixels {
        return Match::Different(differ as f64 / pixels as f64);
    }
    let coloured = a.chunks_exact(4).filter(|p| p[0].abs_diff(p[2]) > 40).count();
    let edges = a.chunks_exact(4).zip(a.chunks_exact(4).skip(1)).filter(|(a, b)| a[1].abs_diff(b[1]) > 16).count();
    if coloured * 100 > pixels && edges * 200 > pixels { Match::Same } else { Match::Plain }
}

/// What `draw` leaves in a small RGBA target. The window's own target, viewport and clipping come back.
unsafe fn offscreen(gl: &glow::Context, draw: impl FnOnce() -> Result<(), String>) -> Result<Vec<u8>, String> {
    let framebuffer = |name| std::num::NonZeroU32::new(gl.get_parameter_i32(name) as u32).map(glow::NativeFramebuffer);
    let (to, from) = (framebuffer(glow::DRAW_FRAMEBUFFER_BINDING), framebuffer(glow::READ_FRAMEBUFFER_BINDING));
    let mut viewport = [0; 4];
    gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
    let clipped = gl.is_enabled(glow::SCISSOR_TEST);
    let [w, h] = CHECK;
    let target = gl.create_framebuffer()?;
    let colour = gl.create_renderbuffer()?;
    gl.bind_renderbuffer(glow::RENDERBUFFER, Some(colour));
    gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, w, h);
    gl.bind_renderbuffer(glow::RENDERBUFFER, None);
    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
    gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(colour));
    let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
    let mut pixels = vec![0; (w * h * 4) as usize];
    let mut drawn = Err("no target for the check".to_string());
    if complete {
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::BLEND);
        gl.disable(glow::DEPTH_TEST);
        gl.viewport(0, 0, w, h);
        drawn = draw();
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
        gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
    }
    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, to);
    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, from);
    gl.delete_framebuffer(target);
    gl.delete_renderbuffer(colour);
    gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
    if clipped {
        gl.enable(glow::SCISSOR_TEST);
    }
    drawn.map(|()| pixels)
}

// The same sums as the uploaded picture's shader (gpu.rs). Positions are in pixels, because a surface
// may be larger than its picture (padding) and IOSurface textures are addressed in pixels.
const FRAGMENT: &str = "
#ifdef GL_ES
precision highp float;
precision highp int;
#endif
uniform PLANE luma;
uniform PLANE chroma;
uniform int full_colour;
uniform ivec2 shown;
uniform ivec2 frame;
uniform vec4 scale;
in vec2 coordinate;
out vec4 colour;
vec2 at(vec2 size, vec2 to_texture) {
    return clamp(coordinate * size, vec2(0.5), size - vec2(0.5)) * to_texture;
}
vec3 full(ivec2 p) {
    p = clamp(p, ivec2(0), shown - ivec2(1));
    vec2 cr = TEXEL(chroma, ivec2(p.x / 2, p.y)).rg;
    return vec3(TEXEL(luma, p).r, TEXEL(luma, ivec2(p.x, p.y + shown.y)).r, (p.x % 2 == 0) ? cr.r : cr.g);
}
void main() {
    vec3 s;
    if (full_colour == 1) {
        vec2 f = coordinate * vec2(shown) - 0.5;
        ivec2 i = ivec2(floor(f));
        vec2 t = f - floor(f);
        s = mix(mix(full(i), full(i + ivec2(1, 0)), t.x), mix(full(i + ivec2(0, 1)), full(i + ivec2(1, 1)), t.x), t.y);
    } else {
        s = vec3(texture(luma, at(vec2(frame), scale.xy)).r, texture(chroma, at(vec2((frame + ivec2(1)) / 2), scale.zw)).rg);
    }
    float y = 1.164383 * (s.x - 0.0627451);
    vec2 c = s.yz - vec2(0.5019608);
    colour = vec4(
        y + 1.792741 * c.y,
        y - 0.213249 * c.x - 0.532909 * c.y,
        y + 2.112402 * c.x,
        1.0);
}";

/// VA-API surfaces as EGL images. X11 windows usually draw through GLX, which can't import them.
#[cfg(target_os = "linux")]
mod platform {
    use crate::video::linux_surface::{open, symbol, Surface};
    use eframe::glow::{self, HasContext};
    use std::ffi::{c_char, c_void, CStr};
    use std::os::fd::AsRawFd;

    pub const NAME: &str = "VA-API through EGL";
    pub const TARGET: u32 = glow::TEXTURE_2D;
    pub const DEFINES: &str = "#define PLANE sampler2D\n#define TEXEL(s, p) texelFetch(s, p, 0)\n";

    pub fn scale(size: [u32; 2]) -> [f32; 2] {
        size.map(|n| 1.0 / n.max(1) as f32)
    }

    type Create = unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, *const i32) -> *mut c_void;
    type Destroy = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
    type Target = unsafe extern "C" fn(u32, *mut c_void);

    pub struct Importer {
        display: *mut c_void,
        create: Create,
        destroy: Destroy,
        target: Target,
        modifiers: bool,
    }
    // SAFETY: used only in the window's paint callback, on the thread that owns the OpenGL context.
    unsafe impl Send for Importer {}
    unsafe impl Sync for Importer {}

    const EXTENSIONS: i32 = 0x3055;
    const LINUX_DMA_BUF: u32 = 0x3270;
    const NO_MODIFIER: u64 = 0x00ff_ffff_ffff_ffff;

    impl Importer {
        /// The window's OpenGL context must be current.
        pub fn new() -> Result<Self, String> {
            // SAFETY: names and signatures from EGL 1.5 and the extensions checked for below.
            unsafe {
                let egl = open(c"libEGL.so.1").ok_or("no EGL library")?;
                let context: unsafe extern "C" fn() -> *mut c_void = symbol(egl, c"eglGetCurrentContext").ok_or("no eglGetCurrentContext")?;
                let display: unsafe extern "C" fn() -> *mut c_void = symbol(egl, c"eglGetCurrentDisplay").ok_or("no eglGetCurrentDisplay")?;
                let query: unsafe extern "C" fn(*mut c_void, i32) -> *const c_char = symbol(egl, c"eglQueryString").ok_or("no eglQueryString")?;
                let address: unsafe extern "C" fn(*const c_char) -> *mut c_void = symbol(egl, c"eglGetProcAddress").ok_or("no eglGetProcAddress")?;
                if context().is_null() {
                    return Err("the window doesn't use EGL".into());
                }
                let display = display();
                let text = query(display, EXTENSIONS);
                let extensions = if text.is_null() { String::new() } else { CStr::from_ptr(text).to_string_lossy().into_owned() };
                let has = |name: &str| extensions.split(' ').any(|e| e == name);
                if !has("EGL_EXT_image_dma_buf_import") {
                    return Err("EGL can't import DMA-BUFs".into());
                }
                let load = |name: &CStr| {
                    let f = address(name.as_ptr());
                    if f.is_null() { Err(format!("no {}", name.to_string_lossy())) } else { Ok(f) }
                };
                Ok(Self {
                    display,
                    create: std::mem::transmute::<*mut c_void, Create>(load(c"eglCreateImageKHR")?),
                    destroy: std::mem::transmute::<*mut c_void, Destroy>(load(c"eglDestroyImageKHR")?),
                    target: std::mem::transmute::<*mut c_void, Target>(load(c"glEGLImageTargetTexture2DOES")?),
                    modifiers: has("EGL_EXT_image_dma_buf_import_modifiers"),
                })
            }
        }

        pub unsafe fn import(&mut self, gl: &glow::Context, surface: &Surface, textures: [glow::Texture; 2]) -> Result<[[u32; 2]; 2], String> {
            for (plane, texture) in surface.planes.iter().zip(textures) {
                // width, height, format, then the first memory plane's handle, offset and pitch
                let mut attributes = vec![
                    0x3057, plane.size[0] as i32, 0x3056, plane.size[1] as i32, 0x3271, plane.fourcc as i32,
                    0x3272, plane.fd.as_raw_fd(), 0x3273, plane.offset as i32, 0x3274, plane.pitch as i32,
                ];
                if plane.modifier != NO_MODIFIER {
                    if self.modifiers {
                        attributes.extend([0x3443, plane.modifier as u32 as i32, 0x3444, (plane.modifier >> 32) as i32]);
                    } else if plane.modifier != 0 {
                        return Err("EGL doesn't take the surface's layout".into());
                    }
                }
                attributes.push(0x3038);
                let image = (self.create)(self.display, std::ptr::null_mut(), LINUX_DMA_BUF, std::ptr::null_mut(), attributes.as_ptr());
                if image.is_null() {
                    return Err(format!("EGL refused the surface (layout {:x})", plane.modifier));
                }
                gl.bind_texture(TARGET, Some(texture));
                (self.target)(TARGET, image);
                gl.bind_texture(TARGET, None);
                // The texture keeps the memory.
                (self.destroy)(self.display, image);
                let error = gl.get_error();
                if error != glow::NO_ERROR {
                    return Err(format!("OpenGL error {error:x} importing the surface"));
                }
            }
            Ok([surface.planes[0].size, surface.planes[1].size])
        }
    }
}

/// VideoToolbox pictures through their IOSurface, as rectangle textures (the only kind it offers).
#[cfg(target_os = "macos")]
mod platform {
    use crate::video::MacSurface as Surface;
    use eframe::glow::{self, HasContext};
    use std::ffi::c_void;

    pub const NAME: &str = "VideoToolbox through IOSurface";
    pub const TARGET: u32 = 0x84F5; // GL_TEXTURE_RECTANGLE
    pub const DEFINES: &str = "#define PLANE sampler2DRect\n#define TEXEL(s, p) texelFetch(s, p)\n";

    pub fn scale(_: [u32; 2]) -> [f32; 2] {
        [1.0, 1.0]
    }

    #[link(name = "OpenGL", kind = "framework")]
    extern "C" {
        fn CGLGetCurrentContext() -> *mut c_void;
        fn CGLTexImageIOSurface2D(context: *mut c_void, target: u32, internal: u32, width: i32, height: i32, format: u32, kind: u32, surface: *const c_void, plane: u32) -> i32;
    }

    pub struct Importer;

    impl Importer {
        pub fn new() -> Result<Self, String> {
            // SAFETY: a plain query.
            if unsafe { CGLGetCurrentContext() }.is_null() { Err("no OpenGL context".into()) } else { Ok(Self) }
        }

        pub unsafe fn import(&mut self, gl: &glow::Context, surface: &Surface, textures: [glow::Texture; 2]) -> Result<[[u32; 2]; 2], String> {
            let sizes = surface.plane_sizes();
            for (plane, texture) in textures.into_iter().enumerate() {
                let (internal, format) = if plane == 0 { (glow::R8, glow::RED) } else { (glow::RG8, glow::RG) };
                let [w, h] = sizes[plane];
                gl.bind_texture(TARGET, Some(texture));
                let status = CGLTexImageIOSurface2D(CGLGetCurrentContext(), TARGET, internal, w as i32, h as i32, format, glow::UNSIGNED_BYTE, surface.io_surface(), plane as u32);
                gl.bind_texture(TARGET, None);
                let error = gl.get_error();
                if status != 0 || error != glow::NO_ERROR {
                    return Err(format!("OpenGL refused the IOSurface (CGL {status}, error {error:x})"));
                }
            }
            Ok(sizes)
        }
    }
}

#[cfg(test)]
mod tests;
