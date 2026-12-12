//! One borderless window, drawn by egui on the CPU and shown through GDI (softbuffer). Setup is a
//! small, mostly still page, so this needs no GPU driver and carries no renderer.
use egui::{ViewportCommand, ViewportEvent, ViewportId};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use std::{num::NonZeroU32, sync::Arc, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalPosition,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowId},
};

const ROOT: ViewportId = ViewportId::ROOT;

pub trait Page {
    fn update(&mut self, ctx: &egui::Context);
}

type Make = Box<dyn FnOnce(&egui::Context, &Window) -> Box<dyn Page>>;

pub fn run(viewport: egui::ViewportBuilder, make: Make) -> Result<(), String> {
    let events = EventLoop::<Instant>::with_user_event().build().map_err(|e| e.to_string())?;
    let proxy = events.create_proxy();
    let ctx = egui::Context::default();
    ctx.set_request_repaint_callback(move |request| {
        let _ = proxy.send_event(Instant::now() + request.delay);
    });
    let mut runner = Runner { viewport, ctx, make: Some(make), window: None, repaint: None, result: Ok(()) };
    events.run_app(&mut runner).map_err(|e| e.to_string())?;
    runner.result
}

struct Runner {
    viewport: egui::ViewportBuilder,
    ctx: egui::Context,
    make: Option<Make>,
    window: Option<Shown>,
    repaint: Option<Instant>,
    result: Result<(), String>,
}

struct Shown {
    window: Arc<Window>,
    page: Box<dyn Page>,
    input: egui_winit::State,
    info: egui::ViewportInfo,
    gdi: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    renderer: EguiSoftwareRender,
}

impl Shown {
    fn new(ctx: &egui::Context, event_loop: &ActiveEventLoop, viewport: &egui::ViewportBuilder, make: Make) -> Result<Self, String> {
        let window = Arc::new(egui_winit::create_window(ctx, event_loop, viewport).map_err(|e| e.to_string())?);
        // Centre it on the screen it opened on.
        if let Some(monitor) = window.current_monitor() {
            let (screen, at, size) = (monitor.size(), monitor.position(), window.outer_size());
            let x = at.x + (screen.width as i32 - size.width as i32) / 2;
            let y = at.y + (screen.height as i32 - size.height as i32) / 2;
            window.set_outer_position(PhysicalPosition::new(x.max(at.x), y.max(at.y)));
        }
        let input = egui_winit::State::new(ctx.clone(), ROOT, window.as_ref(), Some(window.scale_factor() as f32), window.theme(), Some(4096));
        let mut info = egui::ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        let context = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let gdi = softbuffer::Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
        let page = make(ctx, &window);
        window.set_visible(true);
        window.request_redraw();
        Ok(Self { window, page, input, info, gdi, renderer: EguiSoftwareRender::new(ColorFieldOrder::Bgra) })
    }

    /// Draws one frame. Returns true when the window should close.
    fn draw(&mut self, ctx: &egui::Context) -> Result<bool, String> {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(false);
        };
        egui_winit::update_viewport_info(&mut self.info, ctx, &self.window, false);
        let mut raw = self.input.take_egui_input(&self.window);
        let close = self.info.events.contains(&ViewportEvent::Close);
        raw.viewports.insert(ROOT, self.info.clone());
        self.info.events.clear();
        let output = ctx.run(raw, |ctx| self.page.update(ctx));
        self.input.handle_platform_output(&self.window, output.platform_output);
        let commands = output.viewport_output.get(&ROOT).map(|root| root.commands.as_slice()).unwrap_or_default();
        if close && !commands.contains(&ViewportCommand::CancelClose) {
            return Ok(true);
        }
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(ctx, &mut self.info, commands.iter().cloned(), &self.window, &mut actions);
        if self.info.events.contains(&ViewportEvent::Close) {
            self.window.request_redraw();
        }
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        self.gdi.resize(width, height).map_err(|e| e.to_string())?;
        let mut buffer = self.gdi.buffer_mut().map_err(|e| e.to_string())?;
        let pixels: &mut [[u8; 4]] = bytemuck::cast_slice_mut(&mut buffer);
        let mut target = BufferMutRef::new(pixels, width.get() as usize, height.get() as usize);
        self.renderer.render(&mut target, &jobs, &output.textures_delta, output.pixels_per_point);
        buffer.present().map_err(|e| e.to_string())?;
        Ok(false)
    }
}

impl ApplicationHandler<Instant> for Runner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(make) = self.make.take() else { return };
        match Shown::new(&self.ctx, event_loop, &self.viewport, make) {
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
        if self.repaint.is_some_and(|repaint| repaint <= Instant::now()) {
            self.repaint = None;
            if let Some(shown) = &self.window {
                shown.window.request_redraw();
            }
        }
        event_loop.set_control_flow(self.repaint.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(shown) = self.window.as_mut().filter(|s| s.window.id() == id) else { return };
        let response = shown.input.on_window_event(&shown.window, &event);
        if event == WindowEvent::CloseRequested {
            shown.info.events.push(ViewportEvent::Close);
            shown.window.request_redraw();
        }
        if response.repaint {
            shown.window.request_redraw();
        }
        if event == WindowEvent::RedrawRequested {
            match shown.draw(&self.ctx) {
                Ok(false) => return,
                Ok(true) => {}
                Err(err) => self.result = Err(err),
            }
            event_loop.exit();
        }
    }
}
