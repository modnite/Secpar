//! The host's pointer as this computer's own cursor.
//!
//! While the pointer is over the picture, the window's OS cursor takes the host's shape (a text
//! cursor, resize arrows, a web page's own cursor), scaled with the picture. The OS moves it, so it
//! never trails the mouse, and the host's pointer is never in the video, so there is only one.
//! The window shows no cursor while the host hides its own (games). The shape is also kept as a
//! texture, painted where the host's pointer is when the local pointer is elsewhere.
//!
//! eframe keeps winit's event loop to itself, and winit only makes custom cursors there, so the
//! UI runs on its own winit loop ([`run`]) that makes them through the patched egui-winit
//! (vendor/egui-winit/SECPAR.md).
use eframe::egui;
use egui_winit::host_cursor as os;
use egui_winit::winit;
use winit::application::ApplicationHandler;
use winit::event_loop::ActiveEventLoop;

/// The largest cursor made, in pixels each way.
const MAX_SIDE: f32 = 256.;

/// A pointer shape from the host.
pub struct Shape {
    id: u64,
    rgba: image::RgbaImage,
    hotspot: [u32; 2],
    /// The standard cursor it is, by CSS name, when the host knows.
    name: Option<String>,
    pub texture: egui::TextureHandle,
}

impl Shape {
    /// The shape's size in stream pixels and its hot spot.
    pub fn size(&self) -> egui::Vec2 {
        egui::vec2(self.rgba.width() as f32, self.rgba.height() as f32)
    }
    pub fn hotspot(&self) -> egui::Vec2 {
        egui::vec2(self.hotspot[0] as f32, self.hotspot[1] as f32)
    }
    /// This computer's own cursor of the same kind, for a standard host cursor.
    pub fn icon(&self) -> Option<egui::CursorIcon> {
        icon(self.name.as_deref()?)
    }
}

/// A standard cursor's CSS name (`cursor.shape` `name`) as this computer's own cursor.
pub fn icon(name: &str) -> Option<egui::CursorIcon> {
    use egui::CursorIcon as C;
    Some(match name {
        "default" => C::Default,
        "text" => C::Text,
        "wait" => C::Wait,
        "progress" => C::Progress,
        "crosshair" => C::Crosshair,
        "pointer" => C::PointingHand,
        "help" => C::Help,
        "not-allowed" => C::NotAllowed,
        "move" => C::Move,
        "ns-resize" => C::ResizeVertical,
        "ew-resize" => C::ResizeHorizontal,
        "nwse-resize" => C::ResizeNwSe,
        "nesw-resize" => C::ResizeNeSw,
        _ => return None,
    })
}

/// Reads a `cursor.shape` PNG. None for anything that is not a sane small image.
pub fn decode(ctx: &egui::Context, png: &[u8], hotspot: [i32; 2], name: Option<String>) -> Option<Shape> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(png)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(512);
    limits.max_image_height = Some(512);
    limits.max_alloc = Some(4 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return None;
    }
    let texture = ctx.load_texture(
        "Remote cursor",
        egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw()),
        egui::TextureOptions::LINEAR,
    );
    Some(Shape {
        id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        hotspot: [hotspot[0].clamp(0, w as i32 - 1) as u32, hotspot[1].clamp(0, h as i32 - 1) as u32],
        rgba,
        name,
        texture,
    })
}

/// What the window's cursor should be this frame.
pub enum Want<'a> {
    /// egui's own cursor (the local arrow, or a text cursor over a field).
    Local,
    /// None over the window.
    Hidden,
    /// The host's shape, `scale` cursor pixels per stream pixel.
    Host(&'a Shape, f32),
}

/// Cursor pixels per picture pixel, for a picture drawn at `points_per_pixel` points per stream
/// pixel.
pub fn scale(points_per_pixel: f32, pixels_per_point: f32) -> f32 { points_per_pixel * pixels_per_point }

pub fn apply(ctx: &egui::Context, want: Want) {
    match want {
        Want::Local => os::clear(),
        Want::Hidden => os::hide(),
        Want::Host(shape, scale) => {
            // Sixteenths, so a window being resized makes a few cursors rather than one a frame.
            let step = (scale.clamp(0.05, 16.) * 16.).round();
            // macOS sizes a pointer in points, 2 pixels each on a Retina display.
            let density = if cfg!(target_os = "macos") { ctx.native_pixels_per_point().unwrap_or(1.).round().clamp(1., 4.) } else { 1. };
            let key = shape.id << 16 | (density as u64) << 12 | step as u64;
            if !os::show(key, || image(shape, step / 16., density)) {
                // Made by the event loop before the next frame.
                ctx.request_repaint();
            }
        }
    }
}

fn image(shape: &Shape, scale: f32, density: f32) -> Option<os::Image> {
    let (w, h) = (shape.rgba.width() as f32, shape.rgba.height() as f32);
    let scale = scale.min(MAX_SIDE * density / w.max(h));
    let (sw, sh) = ((w * scale).round().max(1.), (h * scale).round().max(1.));
    let rgba = if sw as u32 == shape.rgba.width() && sh as u32 == shape.rgba.height() {
        shape.rgba.clone()
    } else {
        // Smooth when shrinking; crisp when growing, as the host draws its own cursor.
        let filter = if scale < 1. { image::imageops::FilterType::Triangle } else { image::imageops::FilterType::Nearest };
        image::imageops::resize(&shape.rgba, sw as u32, sh as u32, filter)
    };
    Some(os::Image {
        width: sw as u16,
        height: sh as u16,
        hotspot_x: (shape.hotspot[0] as f32 * sw / w).floor() as u16,
        hotspot_y: (shape.hotspot[1] as f32 * sh / h).floor() as u16,
        rgba: rgba.into_raw(),
        density,
    })
}

/// Runs eframe on its own winit loop that also makes the cursors [`apply`] asks for.
pub fn run(app_name: &str, options: eframe::NativeOptions, app: eframe::AppCreator<'_>) -> eframe::Result {
    use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;
    let mut events = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    #[cfg(target_os = "macos")]
    os::set_density(crate::mac_cursor::density);
    let mut ui = Loop { app: eframe::create_native(app_name, options, app, &events), last_motion: None };
    events.run_app_on_demand(&mut ui)?;
    Ok(())
}

/// Makes any cursor asked for before eframe handles each event.
pub fn realize(event_loop: &ActiveEventLoop) {
    os::realize(event_loop);
}

/// The mouse is grabbed for relative input (set by the app).
static GRABBED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_grabbed(on: bool) {
    GRABBED.store(on, std::sync::atomic::Ordering::Relaxed);
}

struct Loop<'a> {
    app: eframe::EframeWinitApplication<'a>,
    /// The last raw mouse movement on X11, to drop its twin (see `device_event`).
    last_motion: Option<((f64, f64), std::time::Instant)>,
}

impl Loop<'_> {
    /// X11 sends each raw mouse movement twice while the window grabs the pointer: once for the
    /// root window's selection and once to the grabbing client, and winit passes both on, so a
    /// locked mouse moved the host's pointer twice as far. The twin is identical and arrives at
    /// once after it.
    fn twin(&mut self, event_loop: &ActiveEventLoop, event: &winit::event::DeviceEvent) -> bool {
        #[cfg(target_os = "linux")]
        if let winit::event::DeviceEvent::MouseMotion { delta } = event {
            use winit::platform::x11::ActiveEventLoopExtX11 as _;
            if !event_loop.is_x11() || !GRABBED.load(std::sync::atomic::Ordering::Relaxed) {
                return false;
            }
            let now = std::time::Instant::now();
            if self.last_motion.take().is_some_and(|(d, at)| d == *delta && now - at < std::time::Duration::from_millis(1)) {
                return true;
            }
            self.last_motion = Some((*delta, now));
        }
        let _ = (event_loop, event);
        false
    }
}

impl ApplicationHandler<eframe::UserEvent> for Loop<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.app.resumed(event_loop);
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: winit::window::WindowId, event: winit::event::WindowEvent) {
        realize(event_loop);
        let frame = matches!(event, winit::event::WindowEvent::RedrawRequested);
        self.app.window_event(event_loop, id, event);
        // eframe draws and swaps inside this event.
        if frame { crate::video::frame_swapped(); }
    }
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: winit::event::StartCause) {
        realize(event_loop);
        self.app.new_events(event_loop, cause);
    }
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        realize(event_loop);
        self.app.user_event(event_loop, event);
    }
    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: winit::event::DeviceId, event: winit::event::DeviceEvent) {
        if self.twin(event_loop, &event) {
            return;
        }
        self.app.device_event(event_loop, id, event);
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        realize(event_loop);
        self.app.about_to_wait(event_loop);
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.app.suspended(event_loop);
    }
    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.app.exiting(event_loop);
    }
    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.app.memory_warning(event_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(w: u32, h: u32, hotspot: [u32; 2]) -> Shape {
        let ctx = egui::Context::default();
        let rgba = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]));
        let texture = ctx.load_texture("t", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw()), Default::default());
        Shape { id: 1, rgba, hotspot, name: None, texture }
    }

    #[test]
    fn scales_image_and_hotspot() {
        let s = shape(32, 32, [8, 16]);
        let i = image(&s, 1.5, 1.).unwrap();
        assert_eq!((i.width, i.height, i.hotspot_x, i.hotspot_y), (48, 48, 12, 24));
        assert_eq!(i.rgba.len(), 48 * 48 * 4);
        let i = image(&s, 0.5, 1.).unwrap();
        assert_eq!((i.width, i.height, i.hotspot_x, i.hotspot_y), (16, 16, 4, 8));
    }

    #[test]
    fn caps_the_size() {
        let s = shape(64, 32, [63, 31]);
        let i = image(&s, 16., 1.).unwrap();
        assert_eq!((i.width, i.height), (256, 128));
        let two = image(&s, 16., 2.).unwrap();
        assert_eq!((two.width, two.height, two.density), (512, 256, 2.), "as large in points");
        assert!(i.hotspot_x < i.width && i.hotspot_y < i.height);
    }

    #[test]
    fn decodes_and_clamps_the_hotspot() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let ctx = egui::Context::default();
        let s = decode(&ctx, &png, [9, -3], Some("text".into())).unwrap();
        assert_eq!(s.hotspot, [3, 0]);
        assert_eq!(s.icon(), Some(egui::CursorIcon::Text));
        assert!(decode(&ctx, b"not a png", [0, 0], None).is_none());
        assert_eq!(icon("ew-resize"), Some(egui::CursorIcon::ResizeHorizontal));
        assert_eq!(icon("an-app-cursor"), None);
    }
}
