//! Windows CPU rendering while idle, with a hardware painter for outgoing streams.
use crate::{gpu, App};
use eframe::{egui, egui_wgpu, App as _};
use egui::{ViewportCommand, ViewportEvent, ViewportId};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
#[cfg(feature = "ui-review")]
use std::time::Duration;
use std::{collections::HashMap, num::NonZeroU32, sync::Arc, time::Instant};
#[cfg(feature = "ui-review")]
use tokio::sync::mpsc;
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    platform::windows::WindowAttributesExtWindows,
    window::{Window, WindowId},
};

const ROOT: ViewportId = ViewportId::ROOT;

pub(crate) fn enabled() -> bool {
    if cfg!(feature = "ui-review") {
        std::env::var_os("SECPAR_REVIEW_GDI_UI").is_some()
    } else {
        !std::env::var("SECPAR_IDLE_UI").is_ok_and(|value| value.eq_ignore_ascii_case("hardware"))
            && !std::env::var("SECPAR_RENDERER")
                .is_ok_and(|value| value.eq_ignore_ascii_case("opengl"))
    }
}

pub(crate) fn run(viewport: egui::ViewportBuilder) -> eframe::Result {
    let events = EventLoop::<Instant>::with_user_event().build()?;
    let proxy = events.create_proxy();
    let ctx = egui::Context::default();
    ctx.set_request_repaint_callback(move |request| {
        let _ = proxy.send_event(Instant::now() + request.delay);
    });
    let mut ui = Review {
        viewport,
        ctx,
        window: None,
        repaint: None,
        result: Ok(()),
    };
    events.run_app(&mut ui)?;
    ui.result
}

struct Review {
    viewport: egui::ViewportBuilder,
    ctx: egui::Context,
    window: Option<UiWindow>,
    repaint: Option<Instant>,
    result: eframe::Result,
}

struct UiWindow {
    window: Arc<Window>,
    app: App,
    input: egui_winit::State,
    info: egui::ViewportInfo,
    painter: Painter,
    textures: HashMap<egui::TextureId, egui::epaint::ImageDelta>,
    tried_gpu: bool,
    #[cfg(feature = "ui-review")]
    cycle: Option<Cycle>,
}

enum Painter {
    Software {
        gdi: softbuffer::Surface<Arc<Window>, Arc<Window>>,
        renderer: EguiSoftwareRender,
    },
    Hardware {
        painter: egui_wgpu::winit::Painter,
        surface: Arc<Window>,
    },
}

#[cfg(feature = "ui-review")]
enum Cycle {
    Idle(Instant),
    Streaming(Instant, mpsc::Sender<crate::Event>),
}

fn error(err: impl std::error::Error) -> eframe::Error {
    eframe::Error::AppCreation(err.to_string().into())
}

impl Painter {
    fn software(window: &Arc<Window>) -> eframe::Result<Self> {
        let context = softbuffer::Context::new(window.clone()).map_err(error)?;
        let gdi = softbuffer::Surface::new(&context, window.clone()).map_err(error)?;
        #[cfg(feature = "ui-review")]
        eprintln!("secpar review: GDI renderer ready");
        Ok(Self::Software {
            gdi,
            renderer: EguiSoftwareRender::new(ColorFieldOrder::Bgra),
        })
    }

    fn hardware(
        ctx: &egui::Context,
        window: &Window,
        event_loop: &ActiveEventLoop,
    ) -> eframe::Result<(Self, gpu::Handle)> {
        use raw_window_handle::HasWindowHandle as _;
        use windows_sys::Win32::UI::Shell::SetWindowSubclass;

        let mut options = eframe::NativeOptions::default();
        gpu::choose_renderer(&mut options);
        if options.renderer != eframe::Renderer::Wgpu {
            return Err(eframe::Error::AppCreation(
                "Direct3D 12 renderer unavailable".into(),
            ));
        }
        // A flip-model swap chain permanently displaces GDI on its HWND.
        // The parent stays GDI-only, and the child owns stream presentation.
        let parent = window.window_handle().map_err(error)?.as_raw();
        let attributes = Window::default_attributes()
            .with_visible(false)
            .with_active(false)
            .with_decorations(false)
            .with_drag_and_drop(false)
            .with_inner_size(window.inner_size());
        // The parent outlives the painter and its child window.
        let surface = Arc::new(
            event_loop.create_window(unsafe { attributes.with_parent_window(Some(parent)) })?,
        );
        let native = crate::native_window::NativeWindow::from_window(surface.as_ref())
            .ok_or_else(|| eframe::Error::AppCreation("Stream window handle unavailable".into()))?;
        if unsafe { SetWindowSubclass(native.raw() as _, Some(stream_window_proc), 1, 0) } == 0 {
            return Err(error(std::io::Error::last_os_error()));
        }
        // The parent asks for WM_MOUSELEAVE, which Windows sends as soon as the pointer is over this
        // child: winit would then report the pointer gone and egui would ignore clicks.
        if let raw_window_handle::RawWindowHandle::Win32(handle) = parent {
            unsafe { SetWindowSubclass(handle.hwnd.get() as _, Some(parent_window_proc), 2, native.raw() as usize) };
        }
        surface.set_outer_position(PhysicalPosition::new(0, 0));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(error)?;
        runtime.block_on(async {
            let mut painter = egui_wgpu::winit::Painter::new(
                ctx.clone(),
                options.wgpu_options,
                false,
                egui_wgpu::RendererOptions::default(),
            )
            .await;
            painter
                .set_window(ROOT, Some(surface.clone()))
                .await
                .map_err(eframe::Error::Wgpu)?;
            let state = painter.render_state().ok_or_else(|| {
                eframe::Error::AppCreation("Direct3D 12 render state unavailable".into())
            })?;
            let handle = gpu::new_hardware_renderer(None, &state);
            #[cfg(feature = "ui-review")]
            eprintln!("secpar review: hardware renderer ready");
            Ok((Self::Hardware { painter, surface }, handle))
        })
    }
}

const WM_MOUSELEAVE: u32 = 0x02A3;

unsafe extern "system" fn parent_window_proc(
    window: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _: usize,
    child: usize,
) -> isize {
    use windows_sys::Win32::UI::{Shell::DefSubclassProc, WindowsAndMessaging::*};
    if message == WM_MOUSELEAVE {
        let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut point) } != 0 && unsafe { WindowFromPoint(point) } as usize == child {
            return 0;
        }
    }
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

unsafe extern "system" fn stream_window_proc(
    window: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _: usize,
    _: usize,
) -> isize {
    use windows_sys::Win32::UI::{Shell::DefSubclassProc, WindowsAndMessaging::*};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    // The child only presents the stream; the parent window owns all input. It covers the parent's
    // client area from its origin, so client coordinates are the same in both. (HTTRANSPARENT sent
    // clicks to whatever window was behind Secpar, and a disabled child got none at all.)
    let parent = unsafe { GetParent(window) };
    match message {
        WM_SETFOCUS if !parent.is_null() => {
            unsafe { SetFocus(parent) };
            0
        }
        WM_MOUSEFIRST..=WM_MOUSELAST | WM_SETCURSOR if !parent.is_null() => {
            if message == WM_MOUSEMOVE {
                // The child reports the real exit, which the parent then hears as its own.
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
                let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: window, dwHoverTime: 0 };
                unsafe { TrackMouseEvent(&mut track) };
            }
            let wparam = if message == WM_SETCURSOR { parent as usize } else { wparam };
            unsafe { SendMessageW(parent, message, wparam, lparam) }
        }
        WM_MOUSELEAVE if !parent.is_null() => unsafe { SendMessageW(parent, WM_MOUSELEAVE, 0, 0) },
        WM_ERASEBKGND => 1,
        _ => unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
}

impl UiWindow {
    fn new(
        ctx: &egui::Context,
        event_loop: &ActiveEventLoop,
        viewport: &egui::ViewportBuilder,
    ) -> eframe::Result<Self> {
        let window = Arc::new(egui_winit::create_window(ctx, event_loop, viewport)?);
        let input = egui_winit::State::new(
            ctx.clone(),
            ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(4096),
        );
        let mut info = egui::ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        let painter = Painter::software(&window)?;
        let native = crate::native_window::NativeWindow::from_window(window.as_ref());
        let tray = native.and_then(|window| crate::tray::Tray::in_window(window, ctx.clone()));
        let app = App::with_window(ctx, tray, None, native);
        #[cfg(feature = "ui-review")]
        let cycle = std::env::var_os("SECPAR_REVIEW_GDI_CYCLE")
            .map(|_| Cycle::Idle(Instant::now() + Duration::from_secs(12)));
        window.request_redraw();
        Ok(Self {
            window,
            app,
            input,
            info,
            painter,
            textures: HashMap::new(),
            tried_gpu: false,
            #[cfg(feature = "ui-review")]
            cycle,
        })
    }

    #[cfg(feature = "ui-review")]
    fn advance_cycle(&mut self, ctx: &egui::Context) {
        self.cycle = match self.cycle.take() {
            Some(Cycle::Idle(start)) if Instant::now() >= start => {
                let (command, commands) = mpsc::channel(8);
                let (event, events) = mpsc::channel(8);
                self.app.review_commands = Some(commands);
                self.app.command = Some(command);
                self.app.events = Some(events);
                self.app.dimensions = [1280, 720];
                self.app.status = "Review stream".into();
                self.app.texture = Some(ctx.load_texture(
                    "Review stream",
                    egui::ColorImage::filled([1, 1], egui::Color32::BLACK),
                    egui::TextureOptions::LINEAR,
                ));
                Some(Cycle::Streaming(
                    Instant::now() + Duration::from_secs(12),
                    event,
                ))
            }
            Some(Cycle::Streaming(end, event)) if Instant::now() >= end => {
                let _ = event.try_send(crate::Event::Ended("Disconnected".into()));
                None
            }
            other => other,
        };
        if let Some(Cycle::Streaming(_, _)) = &self.cycle {
            if !self.app.gpu_live {
                if let Some(handle) = &self.app.gpu {
                    gpu::submit(handle, crate::picture::Picture::bars(1280, 720));
                    self.app.gpu_live = true;
                }
            }
        }
        if let Some(cycle) = &self.cycle {
            let next = match cycle {
                Cycle::Idle(start) => *start,
                Cycle::Streaming(end, _) => *end,
            };
            ctx.request_repaint_after(next.saturating_duration_since(Instant::now()));
        }
    }

    fn draw(&mut self, ctx: &egui::Context, event_loop: &ActiveEventLoop) -> eframe::Result<bool> {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(false);
        };
        #[cfg(feature = "ui-review")]
        self.advance_cycle(ctx);
        egui_winit::update_viewport_info(&mut self.info, ctx, &self.window, false);
        let mut raw = self.input.take_egui_input(&self.window);
        if let Painter::Hardware { painter, .. } = &self.painter {
            painter.handle_screenshots(&mut raw.events);
        }
        let close = self.info.events.contains(&ViewportEvent::Close);
        raw.viewports.insert(ROOT, self.info.clone());
        self.info.events.clear();
        self.app.raw_input_hook(ctx, &mut raw);
        let output = ctx.run(raw, |ctx| self.app.update_inner(ctx));
        self.input
            .handle_platform_output(&self.window, output.platform_output);

        let active = self.app.command.is_some();
        let mut changed = false;
        if active && !self.tried_gpu {
            self.tried_gpu = true;
            match Painter::hardware(ctx, &self.window, event_loop) {
                Ok((painter, handle)) => {
                    self.painter = painter;
                    self.app.gpu = Some(handle);
                    changed = true;
                }
                Err(err) => eprintln!("secpar: {err}"),
            }
        } else if !active {
            self.tried_gpu = false;
            if let Painter::Hardware { surface, .. } = &self.painter {
                surface.set_visible(false);
                self.app.gpu = None;
                self.painter = Painter::software(&self.window)?;
                changed = true;
            }
        }

        let mut delta = output.textures_delta;
        for (id, update) in &delta.set {
            if let Some([left, top]) = update.pos {
                let full = self
                    .textures
                    .get_mut(id)
                    .expect("egui texture exists before a partial update");
                let egui::ImageData::Color(full_image) = &mut full.image;
                let full_image = Arc::make_mut(full_image);
                let egui::ImageData::Color(patch) = &update.image;
                for (row, source) in patch.pixels.chunks_exact(patch.size[0]).enumerate() {
                    let start = (top + row) * full_image.size[0] + left;
                    full_image.pixels[start..start + source.len()].copy_from_slice(source);
                }
                full.options = update.options;
            } else {
                self.textures.insert(*id, update.clone());
            }
        }
        if changed {
            ctx.request_repaint();
            delta.set = self
                .textures
                .iter()
                .map(|(&id, image)| (id, image.clone()))
                .collect();
        }
        for id in &delta.free {
            self.textures.remove(id);
        }

        let commands = output
            .viewport_output
            .get(&ROOT)
            .map(|root| root.commands.as_slice())
            .unwrap_or_default();
        if close && !commands.contains(&ViewportCommand::CancelClose) {
            return Ok(true);
        }
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(
            ctx,
            &mut self.info,
            commands.iter().cloned(),
            &self.window,
            &mut actions,
        );
        if self.info.events.contains(&ViewportEvent::Close) {
            self.window.request_redraw();
        }
        let mut screenshot = Vec::new();
        for action in actions {
            use egui_winit::ActionRequested;
            let event = match action {
                ActionRequested::Screenshot(data) => {
                    screenshot.push(data);
                    continue;
                }
                ActionRequested::Cut => Some(egui::Event::Cut),
                ActionRequested::Copy => Some(egui::Event::Copy),
                ActionRequested::Paste => self
                    .input
                    .clipboard_text()
                    .filter(|text| !text.is_empty())
                    .map(|text| egui::Event::Paste(text.replace("\r\n", "\n"))),
            };
            self.input.egui_input_mut().events.extend(event);
        }
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        match &mut self.painter {
            Painter::Hardware { painter, surface } => {
                let clear = self.app.clear_color(&ctx.style().visuals);
                painter.paint_and_update_textures(
                    ROOT,
                    output.pixels_per_point,
                    clear,
                    &jobs,
                    &delta,
                    screenshot,
                );
                if changed {
                    surface.set_visible(true);
                }
            }
            Painter::Software { gdi, renderer } => {
                gdi.resize(width, height).map_err(error)?;
                let mut buffer = gdi.buffer_mut().map_err(error)?;
                let pixels: &mut [[u8; 4]] = bytemuck::cast_slice_mut(&mut buffer);
                let mut dst =
                    BufferMutRef::new(pixels, width.get() as usize, height.get() as usize);
                renderer.render(&mut dst, &jobs, &delta, output.pixels_per_point);
                if !screenshot.is_empty() {
                    let pixels = pixels
                        .iter()
                        .map(|&[b, g, r, _]| egui::Color32::from_rgb(r, g, b))
                        .collect();
                    let image = Arc::new(egui::ColorImage::new(
                        [width.get() as usize, height.get() as usize],
                        pixels,
                    ));
                    self.input
                        .egui_input_mut()
                        .events
                        .extend(
                            screenshot
                                .into_iter()
                                .map(|user_data| egui::Event::Screenshot {
                                    viewport_id: ROOT,
                                    user_data,
                                    image: image.clone(),
                                }),
                        );
                    self.window.request_redraw();
                }
                buffer.present().map_err(error)?;
            }
        }
        Ok(false)
    }
}

impl ApplicationHandler<Instant> for Review {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        match UiWindow::new(&self.ctx, event_loop, &self.viewport) {
            Ok(window) => self.window = Some(window),
            Err(err) => {
                self.result = Err(err);
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, repaint: Instant) {
        self.repaint = Some(self.repaint.map_or(repaint, |pending| pending.min(repaint)));
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        crate::host_cursor::realize(event_loop);
        if self
            .repaint
            .is_some_and(|repaint| repaint <= Instant::now())
        {
            self.repaint = None;
            if let Some(ui) = &self.window {
                ui.window.request_redraw();
            }
        }
        event_loop.set_control_flow(
            self.repaint
                .map_or(ControlFlow::Wait, ControlFlow::WaitUntil),
        );
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        crate::host_cursor::realize(event_loop);
        let Some(ui) = self.window.as_mut().filter(|ui| ui.window.id() == id) else {
            return;
        };
        let response = ui.input.on_window_event(&ui.window, &event);
        if let (WindowEvent::Resized(size), Painter::Hardware { painter, surface }) =
            (&event, &mut ui.painter)
        {
            if let (Some(width), Some(height)) =
                (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
            {
                let _ = surface.request_inner_size(PhysicalSize::new(width.get(), height.get()));
                painter.on_window_resized(ROOT, width, height);
            }
        }
        if event == WindowEvent::CloseRequested {
            ui.info.events.push(ViewportEvent::Close);
            ui.window.request_redraw();
        }
        if response.repaint {
            ui.window.request_redraw();
        }
        if event == WindowEvent::RedrawRequested {
            match ui.draw(&self.ctx, event_loop) {
                Ok(false) => return,
                Ok(true) => {}
                Err(err) => self.result = Err(err),
            }
            ui.app.exit_inner();
            event_loop.exit();
        }
    }
}
