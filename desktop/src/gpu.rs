//! Draws NV12 pictures with a small shader, so colour conversion and scaling run on the graphics
//! card: with Direct3D 12 on Windows (gpu/d3d.rs), with eframe's OpenGL context elsewhere.
use crate::picture::Picture;
use eframe::{
    egui,
    egui_glow::{self, ShaderVersion},
    glow::{self, HasContext},
};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

pub type Handle = Arc<Mutex<Shared>>;

#[cfg(windows)]
mod d3d;
#[cfg(target_os = "macos")]
pub mod metal;
#[cfg(any(target_os = "macos", test))]
mod presented;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod surfaces;
#[cfg(windows)]
pub use d3d::choose as choose_renderer;
#[cfg(all(windows, feature = "windows-software-ui"))]
pub(crate) use d3d::new as new_hardware_renderer;

/// The window draws with Direct3D 12, so decoded frames are shared with it rather than with OpenGL.
static DIRECT3D: AtomicBool = AtomicBool::new(false);

pub fn direct3d() -> bool {
    DIRECT3D.load(Ordering::Relaxed)
}

/// The shader works in this window.
static SHADER: AtomicBool = AtomicBool::new(false);
/// Drawing decoded frames straight from the decoder (Direct3D textures, VA-API or IOSurface): 0 not tried yet, 1 works, 2 does not.
static INTEROP: AtomicU8 = AtomicU8::new(0);

/// Whether the decoder may leave pictures on the graphics card (video/dxgl.rs, gpu/surfaces.rs).
pub fn interop_usable() -> bool {
    SHADER.load(Ordering::Relaxed) && INTEROP.load(Ordering::Relaxed) != 2
}

/// Pictures go through system memory for the rest of this run. Logged once.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn copy_from_now_on(reason: &str) {
    if INTEROP.swap(2, Ordering::Relaxed) != 2 {
        eprintln!("secpar: decoded pictures are copied: {reason}");
        secpar_client::connlog::note("video", "drawing", &format!("decoded pictures are copied: {reason}"), 0);
    }
}

#[derive(Default)]
pub struct Shared {
    pending: Option<Picture>,
    gl: Option<Resources>,
    failed: bool,
    #[cfg(target_os = "macos")]
    metal: Option<metal::Painter>,
    #[cfg(windows)]
    format: Option<eframe::wgpu::TextureFormat>,
    #[cfg(windows)]
    d3d: Option<d3d::Resources>,
}

struct Resources {
    program: glow::Program,
    packed: Option<glow::UniformLocation>,
    shown: Option<glow::UniformLocation>,
    full_colour: bool,
    vao: glow::VertexArray,
    luma: glow::Texture,
    chroma: glow::Texture,
    size: [usize; 2],
    /// The size the two textures above were made for.
    uploaded: [usize; 2],
    /// The frame on screen when it came straight from the decoder; held so it is not overwritten.
    #[cfg(windows)]
    shown_gpu: Option<crate::video::dxgl::GpuFrame>,
    #[cfg(windows)]
    interop: Option<interop::Interop>,
    /// The decoder's own pictures, once one has come.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    surfaces: Option<surfaces::Surfaces>,
}

/// None when the context is too old for the shader; the caller then converts on the CPU.
pub fn new(cc: &eframe::CreationContext) -> Option<Handle> {
    #[cfg(windows)]
    if let Some(render) = &cc.wgpu_render_state {
        return Some(d3d::new(Some(&cc.egui_ctx), render));
    }
    let gl = cc.gl.as_ref()?;
    let ok = ShaderVersion::get(gl).is_new_shader_interface();
    SHADER.store(ok, Ordering::Relaxed);
    // Which GPU and OpenGL draw the stream, and the machine they run on (Send logs had neither).
    // SAFETY: plain queries on the context eframe made current.
    let (renderer, version) = unsafe { (gl.get_parameter_string(glow::RENDERER), gl.get_parameter_string(glow::VERSION)) };
    secpar_client::connlog::note("video", "renderer", &format!("OpenGL {version} on {renderer}, shader {}, {}", if ok { "yes" } else { "no (CPU colour)" }, machine()), 0);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if ok {
        // SECPAR_COPY_FRAMES=1 keeps to copies (for comparing the two on a machine).
        let asked = std::env::var_os("SECPAR_COPY_FRAMES").map(|_| "SECPAR_COPY_FRAMES is set".to_string());
        if let Some(reason) = asked.or_else(|| surfaces::supported().err()) {
            copy_from_now_on(&reason);
        }
    }
    ok.then(Handle::default)
}

/// The Mac's model and macOS version ("MacBookPro16,2, macOS 12.7.6"); the OS name elsewhere.
fn machine() -> String {
    #[cfg(target_os = "macos")]
    {
        let run = |program: &str, args: &[&str]| std::process::Command::new(program).args(args).output().ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()).unwrap_or_default();
        format!("{}, macOS {}", run("/usr/sbin/sysctl", &["-n", "hw.model"]), run("/usr/bin/sw_vers", &["-productVersion"]))
    }
    #[cfg(not(target_os = "macos"))]
    { std::env::consts::OS.to_string() }
}

pub fn submit(handle: &Handle, picture: Picture) {
    handle.lock().unwrap().pending = Some(picture);
}

pub fn clear_stream(handle: &Handle) {
    let mut shared = handle.lock().unwrap();
    shared.pending = None;
    #[cfg(windows)]
    {
        shared.d3d = None;
    }
    #[cfg(target_os = "macos")]
    if let Some(metal) = &mut shared.metal {
        metal.hide();
    }
    // The decoder's last pictures; the card's memory goes back with them.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(surfaces) = shared.gl.as_mut().and_then(|gl| gl.surfaces.as_mut()) {
        surfaces.release();
    }
}

pub fn failed(handle: &Handle) -> bool {
    handle.lock().unwrap().failed
}

/// Whether [`callback`] will fill its rectangle, so that nothing under it has to be painted.
pub fn covers(handle: &Handle) -> bool {
    let shared = handle.lock().unwrap();
    // Before the first frame it is not known yet; Direct3D is not asked.
    !shared.failed && shared.gl.as_ref().is_some_and(|gl| gl.size != [0, 0])
}

pub fn callback(handle: Handle, rect: egui::Rect) -> egui::PaintCallback {
    #[cfg(windows)]
    if direct3d() {
        return eframe::egui_wgpu::Callback::new_paint_callback(rect, d3d::Draw(handle));
    }
    egui::PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let mut shared = handle.lock().unwrap();
            if shared.failed {
                return;
            }
            #[cfg(target_os = "macos")]
            if metal::draw(&mut shared, painter.gl(), &info) {
                return;
            }
            #[cfg(not(target_os = "macos"))]
            let _ = info;
            if let Err(error) = draw(&mut shared, painter.gl()) {
                // Logged once: the picture is then converted on the CPU, which costs far more.
                eprintln!("secpar: video shader failed, using the CPU instead: {error}");
                shared.failed = true;
                SHADER.store(false, Ordering::Relaxed);
            }

        })),
    }
}

const VERTEX: &str = "
const vec2 corners[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
out vec2 coordinate;
void main() {
    vec2 corner = corners[gl_VertexID];
    coordinate = vec2((corner.x + 1.0) * 0.5, 1.0 - (corner.y + 1.0) * 0.5);
    gl_Position = vec4(corner, 0.0, 1.0);
}";

// Limited-range BT.709, the matrix the Windows host encodes with.
const FRAGMENT: &str = "
#ifdef GL_ES
precision mediump float;
#endif
uniform sampler2D luma;
uniform sampler2D chroma;
uniform int full_colour;
uniform ivec2 shown;
in vec2 coordinate;
out vec4 colour;
// One pixel of a packed 4:4:4 frame (see picture.rs): Y, Cb, Cr.
vec3 full(ivec2 p) {
    p = clamp(p, ivec2(0), shown - ivec2(1));
    vec2 cr = texelFetch(chroma, ivec2(p.x / 2, p.y), 0).rg;
    return vec3(texelFetch(luma, p, 0).r, texelFetch(luma, ivec2(p.x, p.y + shown.y), 0).r, (p.x % 2 == 0) ? cr.r : cr.g);
}
void main() {
    vec3 s;
    if (full_colour == 1) {
        // Bilinear by hand: the planes cannot be filtered as textures.
        vec2 f = coordinate * vec2(shown) - 0.5;
        ivec2 i = ivec2(floor(f));
        vec2 t = f - floor(f);
        s = mix(mix(full(i), full(i + ivec2(1, 0)), t.x), mix(full(i + ivec2(0, 1)), full(i + ivec2(1, 1)), t.x), t.y);
    } else {
        s = vec3(texture(luma, coordinate).r, texture(chroma, coordinate).rg);
    }
    float y = 1.164383 * (s.x - 0.0627451);
    vec2 c = s.yz - vec2(0.5019608);
    colour = vec4(
        y + 1.792741 * c.y,
        y - 0.213249 * c.x - 0.532909 * c.y,
        y + 2.112402 * c.x,
        1.0);
}";

fn draw(shared: &mut Shared, gl: &Arc<glow::Context>) -> Result<(), String> {
    let version = ShaderVersion::get(gl);
    // SAFETY: plain OpenGL calls on the context eframe made current for this callback.
    unsafe {
        if shared.gl.is_none() {
            shared.gl = Some(create(gl, version)?);
        }
        let resources = shared.gl.as_mut().unwrap();
        if let Some(picture) = shared.pending.take() {
            let began=secpar_stream::timing::begin();
            #[cfg(windows)]
            if let Some(frame) = picture.gpu.clone() {
                // Registered once per ring; a failure means the decoder copies frames back from now on.
                if interop::prepare(gl, resources, &frame).is_err() {
                    INTEROP.store(2, Ordering::Relaxed);
                    eprintln!("secpar: OpenGL cannot read Direct3D textures here; frames are copied back");
                    return Ok(());
                }
                INTEROP.store(1, Ordering::Relaxed);
                resources.shown_gpu = Some(frame);
                resources.size = picture.size;
                resources.full_colour = picture.packed;
            } else {
                resources.shown_gpu = None;
                upload(gl, resources, &picture);
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(frame) = picture.gpu.clone() {
                if surfaces::take(gl, resources, frame, picture.packed) {
                    resources.size = picture.size;
                    resources.full_colour = picture.packed;
                }
            } else {
                if let Some(surfaces) = &mut resources.surfaces { surfaces.release(); }
                upload(gl, resources, &picture);
            }
            secpar_stream::timing::elapsed(secpar_stream::timing::Stage::Upload,began);
            secpar_stream::timing::mark(secpar_stream::timing::Stage::Draw);
            if let Some(at) = picture.decoded { crate::delay::drawn(at.elapsed()); }
        }
        if resources.size == [0, 0] {
            return Ok(());
        }
        gl.disable(glow::BLEND);
        gl.disable(glow::DEPTH_TEST);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(surfaces) = resources.surfaces.as_ref().filter(|s| s.active()) {
            surfaces.draw(gl, resources.vao, resources.size, resources.full_colour);
            return Ok(());
        }
        draw_uploaded(gl, resources)
    }
}

/// Draws the picture in the luma and chroma textures (or Direct3D's) into the current viewport.
unsafe fn draw_uploaded(gl: &glow::Context, resources: &Resources) -> Result<(), String> {
    gl.use_program(Some(resources.program));
    gl.uniform_1_i32(resources.packed.as_ref(), resources.full_colour as i32);
    let [w, h] = resources.size;
    gl.uniform_2_i32(resources.shown.as_ref(), w as i32, if resources.full_colour { h as i32 / 2 } else { h as i32 });
    #[cfg(windows)]
    let locked = match (&resources.shown_gpu, &resources.interop) {
        (Some(frame), Some(interop)) => Some(interop.lock(frame.index).ok_or("could not lock the decoded frame")?),
        _ => None,
    };
    #[cfg(not(windows))]
    let locked: Option<(glow::Texture, glow::Texture)> = None;
    let (luma, chroma) = match &locked {
        #[cfg(windows)]
        Some(l) => (l.luma, l.chroma),
        #[cfg(not(windows))]
        Some(l) => *l,
        None => (resources.luma, resources.chroma),
    };
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, Some(luma));
    gl.active_texture(glow::TEXTURE1);
    gl.bind_texture(glow::TEXTURE_2D, Some(chroma));
    gl.bind_vertex_array(Some(resources.vao));
    gl.draw_arrays(glow::TRIANGLES, 0, 3);
    gl.bind_vertex_array(None);
    gl.bind_texture(glow::TEXTURE_2D, None);
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, None);
    drop(locked);
    Ok(())
}

/// The triangle that covers the viewport with `body` as its fragment shader.
unsafe fn link(gl: &glow::Context, version: ShaderVersion, body: &str) -> Result<glow::Program, String> {
    let declaration = version.version_declaration();
    let compile = |kind, body: &str| -> Result<glow::Shader, String> {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, &format!("{declaration}\n{body}"));
        gl.compile_shader(shader);
        if gl.get_shader_compile_status(shader) {
            Ok(shader)
        } else {
            Err(gl.get_shader_info_log(shader))
        }
    };
    let vertex = compile(glow::VERTEX_SHADER, VERTEX)?;
    let fragment = compile(glow::FRAGMENT_SHADER, body)?;
    let program = gl.create_program()?;
    gl.attach_shader(program, vertex);
    gl.attach_shader(program, fragment);
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(gl.get_program_info_log(program));
    }
    gl.delete_shader(vertex);
    gl.delete_shader(fragment);
    gl.use_program(Some(program));
    gl.uniform_1_i32(gl.get_uniform_location(program, "luma").as_ref(), 0);
    gl.uniform_1_i32(gl.get_uniform_location(program, "chroma").as_ref(), 1);
    Ok(program)
}

unsafe fn create(gl: &glow::Context, version: ShaderVersion) -> Result<Resources, String> {
    let program = link(gl, version, FRAGMENT)?;
    let texture = || filtered_texture(gl);
    Ok(Resources {
        packed: gl.get_uniform_location(program, "full_colour"),
        shown: gl.get_uniform_location(program, "shown"),
        full_colour: false,
        program,
        vao: gl.create_vertex_array()?,
        luma: texture()?,
        chroma: texture()?,
        size: [0, 0],
        uploaded: [0, 0],
        #[cfg(windows)]
        shown_gpu: None,
        #[cfg(windows)]
        interop: None,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        surfaces: None,
    })
}

unsafe fn filtered_texture(gl: &glow::Context) -> Result<glow::Texture, String> {
    let texture = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    for (name, value) in [
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
    }
    Ok(texture)
}

/// OpenGL reading the decoder's Direct3D 11 textures through WGL_NV_DX_interop2, which Intel,
/// NVIDIA and AMD drivers provide on Windows.
#[cfg(windows)]
mod interop {
    use super::Resources;
    use crate::video::dxgl::{GpuFrame, Ring};
    use eframe::glow::{self, HasContext};
    use std::ffi::c_void;
    use std::sync::Arc;
    use windows::core::{Interface, PCSTR};
    use windows::Win32::Graphics::OpenGL::wglGetProcAddress;

    type Open = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    type Close = unsafe extern "system" fn(*mut c_void) -> i32;
    type Register = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32) -> *mut c_void;
    type Unregister = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
    type Lock = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32;

    const READ_ONLY: u32 = 0;

    struct Calls {
        open: Open,
        close: Close,
        register: Register,
        unregister: Unregister,
        lock: Lock,
        unlock: Lock,
    }

    unsafe fn load() -> Option<Calls> {
        unsafe fn get<T>(name: &str) -> Option<T> {
            let name = std::ffi::CString::new(name).ok()?;
            let f = wglGetProcAddress(PCSTR(name.as_ptr().cast()))?;
            Some(std::mem::transmute_copy(&f))
        }
        Some(Calls {
            open: get("wglDXOpenDeviceNV")?,
            close: get("wglDXCloseDeviceNV")?,
            register: get("wglDXRegisterObjectNV")?,
            unregister: get("wglDXUnregisterObjectNV")?,
            lock: get("wglDXLockObjectsNV")?,
            unlock: get("wglDXUnlockObjectsNV")?,
        })
    }

    pub struct Interop {
        calls: Calls,
        device: *mut c_void,
        ring: Arc<Ring>,
        gl: Arc<glow::Context>,
        /// Per slot: the OpenGL textures and their interop handles.
        slots: Vec<(glow::Texture, glow::Texture, [*mut c_void; 2])>,
    }

    /// Both textures of one slot, readable by OpenGL until this is dropped.
    pub struct Locked<'a> {
        interop: &'a Interop,
        handles: [*mut c_void; 2],
        pub luma: glow::Texture,
        pub chroma: glow::Texture,
    }
    impl Drop for Locked<'_> {
        fn drop(&mut self) {
            let mut handles = self.handles;
            // SAFETY: the handles were locked by `Interop::lock` on this context.
            unsafe { (self.interop.calls.unlock)(self.interop.device, 2, handles.as_mut_ptr()) };
        }
    }

    // SAFETY: used only inside eframe's paint callback, on the thread that owns the OpenGL context.
    unsafe impl Send for Interop {}
    unsafe impl Sync for Interop {}

    impl Interop {
        pub fn lock(&self, index: usize) -> Option<Locked<'_>> {
            let (luma, chroma, mut handles) = *self.slots.get(index)?;
            // SAFETY: registered handles on this device.
            let ok = unsafe { (self.calls.lock)(self.device, 2, handles.as_mut_ptr()) } != 0;
            ok.then_some(Locked { interop: self, handles, luma, chroma })
        }
    }

    impl Drop for Interop {
        fn drop(&mut self) {
            // SAFETY: everything here was registered or opened by this value on the same context.
            unsafe {
                for (luma, chroma, handles) in self.slots.drain(..) {
                    for h in handles {
                        (self.calls.unregister)(self.device, h);
                    }
                    self.gl.delete_texture(luma);
                    self.gl.delete_texture(chroma);
                }
                (self.calls.close)(self.device);
            }
        }
    }

    /// Makes sure the ring `frame` belongs to is registered with OpenGL.
    pub unsafe fn prepare(gl: &Arc<glow::Context>, resources: &mut Resources, frame: &GpuFrame) -> Result<(), ()> {
        if resources.interop.as_ref().is_some_and(|i| i.ring.id == frame.ring.id) {
            return Ok(());
        }
        // The old ring's textures are let go before the new ones are registered.
        resources.shown_gpu = None;
        resources.interop = None;
        let calls = load().ok_or(())?;
        let device = (calls.open)(frame.ring.device.as_raw());
        if device.is_null() {
            return Err(());
        }
        let mut interop = Interop { calls, device, ring: frame.ring.clone(), gl: gl.clone(), slots: Vec::new() };
        for slot in &frame.ring.slots {
            let luma = super::filtered_texture(gl).map_err(|_| ())?;
            let chroma = super::filtered_texture(gl).map_err(|_| ())?;
            let l = (interop.calls.register)(device, slot.luma.as_raw(), luma.0.get(), glow::TEXTURE_2D, READ_ONLY);
            let c = (interop.calls.register)(device, slot.chroma.as_raw(), chroma.0.get(), glow::TEXTURE_2D, READ_ONLY);
            interop.slots.push((luma, chroma, [l, c]));
            if l.is_null() || c.is_null() {
                return Err(());
            }
        }
        // The filters set on the textures before registering are kept; set them again to be sure.
        for (luma, chroma, _) in &interop.slots {
            for t in [*luma, *chroma] {
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            }
        }
        gl.bind_texture(glow::TEXTURE_2D, None);
        resources.interop = Some(interop);
        Ok(())
    }
}

unsafe fn upload(gl: &glow::Context, resources: &mut Resources, picture: &Picture) {
    let [w, h] = picture.size;
    let [cw, ch] = picture.chroma_size();
    let resized = resources.uploaded != picture.size;
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    for (texture, unit, format, internal, width, height, data) in [
        (resources.luma, glow::TEXTURE0, glow::RED, glow::R8, w, h, &picture.y),
        (resources.chroma, glow::TEXTURE1, glow::RG, glow::RG8, cw, ch, &picture.uv),
    ] {
        gl.active_texture(unit);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        let pixels = glow::PixelUnpackData::Slice(Some(data));
        if resized {
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal as i32,
                width as i32,
                height as i32,
                0,
                format,
                glow::UNSIGNED_BYTE,
                pixels,
            );
        } else {
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                width as i32,
                height as i32,
                format,
                glow::UNSIGNED_BYTE,
                pixels,
            );
        }
    }
    resources.size = picture.size;
    resources.uploaded = picture.size;
    resources.full_colour = picture.packed;
}
