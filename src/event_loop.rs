//! Runs the launcher's window: Windows' events go to egui (through winit and egui-winit),
//! and each frame egui draws is painted in memory (`painter`) and handed to Windows
//! (`layered`), or painted by the graphics card (`gpu`) while hardware acceleration is on.
//! While the launcher is hidden only its logic runs, with nothing drawn.

use crate::{event_log, gpu::GpuPicture, layered::WindowPicture, painter::Painter, step_times, ui::LauncherApp, window};
use egui::{ViewportCommand, ViewportId, ViewportInfo};
use std::time::{Duration, Instant};
use windows::Win32::{Foundation::HWND, Graphics::Dwm::DwmFlush};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalSize},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    platform::windows::WindowAttributesExtWindows,
    window::{Window, WindowId, WindowLevel},
};

/// Longer than one refresh of any monitor.
const ONE_REFRESH: Duration = Duration::from_millis(20);
/// Glyphs and icons are kept in textures up to this wide.
const MAX_TEXTURE_SIDE: usize = 8192;

/// egui asks for a frame, from any thread.
#[derive(Debug)]
struct FrameRequest {
    when: Instant,
    /// egui's passes so far; the request is out of date once more than one has followed.
    passes_so_far: u64,
}

/// Opens the launcher's window `width` points wide, hidden, and runs it until it closes.
/// `start` makes the launcher once the window exists.
pub fn run(width: f32, start: impl FnOnce(&egui::Context, HWND) -> LauncherApp) -> Result<(), Box<dyn std::error::Error>> {
    let events = EventLoop::<FrameRequest>::with_user_event().build()?;
    let mut runner = Runner { width, start: Some(start), frame_requests: events.create_proxy(), launcher: None, failed: None };
    events.run_app(&mut runner)?;
    runner.failed.map_or(Ok(()), Err)
}

struct Runner<F> {
    width: f32,
    start: Option<F>,
    frame_requests: EventLoopProxy<FrameRequest>,
    launcher: Option<RunningLauncher>,
    failed: Option<Box<dyn std::error::Error>>,
}

struct RunningLauncher {
    app: LauncherApp,
    ctx: egui::Context,
    window: Window,
    hwnd: HWND,
    events_to_egui: egui_winit::State,
    /// Input from while the launcher was hidden, for its next drawn frame.
    kept_input: egui::RawInput,
    /// Holds every texture, whichever draws.
    painter: Painter,
    picture: WindowPicture,
    /// Draws instead of `painter` while hardware acceleration is on and works.
    gpu: Option<GpuPicture>,
    next_frame: Option<Instant>,
    last_shown_frame: Option<Instant>,
}

impl<F: FnOnce(&egui::Context, HWND) -> LauncherApp> Runner<F> {
    fn open_window(&mut self, event_loop: &ActiveEventLoop, start: F) -> Result<RunningLauncher, Box<dyn std::error::Error>> {
        let attributes = Window::default_attributes()
            .with_title("FerruLauncher")
            .with_inner_size(LogicalSize::new(self.width, 120.0))
            .with_decorations(false)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_skip_taskbar(true)
            .with_visible(false);
        let window = event_loop.create_window(attributes)?;
        let hwnd = window::hwnd_from(&window).ok_or("the window has no handle")?;
        let ctx = egui::Context::default();
        let requests = self.frame_requests.clone();
        ctx.set_request_repaint_callback(move |info| {
            if let Some(when) = Instant::now().checked_add(info.delay) {
                let _ = requests.send_event(FrameRequest { when, passes_so_far: info.current_cumulative_pass_nr });
            }
        });
        let scale = window.scale_factor() as f32;
        let events_to_egui = egui_winit::State::new(ctx.clone(), ViewportId::ROOT, &window, Some(scale), window.theme(), Some(MAX_TEXTURE_SIDE));
        let app = start(&ctx, hwnd);
        let mut launcher = RunningLauncher {
            app,
            ctx,
            window,
            hwnd,
            events_to_egui,
            kept_input: egui::RawInput::default(),
            painter: Painter::default(),
            picture: WindowPicture::default(),
            gpu: None,
            next_frame: Some(Instant::now()),
            last_shown_frame: None,
        };
        launcher.follow_hardware_acceleration();
        Ok(launcher)
    }
}

impl<F: FnOnce(&egui::Context, HWND) -> LauncherApp> ApplicationHandler<FrameRequest> for Runner<F> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(start) = self.start.take() else { return };
        match self.open_window(event_loop, start) {
            Ok(launcher) => self.launcher = Some(launcher),
            Err(error) => {
                self.failed = Some(error);
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, request: FrameRequest) {
        let Some(launcher) = &mut self.launcher else { return };
        let passes = launcher.ctx.cumulative_pass_nr();
        if passes <= request.passes_so_far + 1 {
            launcher.schedule_frame(request.when);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _window: WindowId, event: WindowEvent) {
        let Some(launcher) = &mut self.launcher else { return };
        let needs_frame = match event {
            WindowEvent::CloseRequested => return event_loop.exit(),
            // Windows keeps the picture itself and never needs it drawn again.
            WindowEvent::RedrawRequested => false,
            WindowEvent::Resized(_) => true,
            _ => false,
        };
        if launcher.events_to_egui.on_window_event(&launcher.window, &event).repaint || needs_frame {
            launcher.schedule_frame(Instant::now());
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(launcher) = &mut self.launcher else { return };
        if launcher.next_frame.is_some_and(|when| when <= Instant::now()) && !launcher.wait_for_last_frame() {
            launcher.run_frame();
        }
        event_loop.set_control_flow(match launcher.next_frame {
            Some(when) if when <= Instant::now() => ControlFlow::Poll,
            Some(when) => ControlFlow::WaitUntil(when),
            None => ControlFlow::Wait,
        });
    }
}

impl RunningLauncher {
    fn schedule_frame(&mut self, when: Instant) {
        self.next_frame = Some(self.next_frame.map_or(when, |sooner| sooner.min(when)));
    }

    /// Waits until Windows has composed the last frame, if that was just now, so no more are
    /// drawn than the monitor shows. Returns whether it waited: input may have come since.
    fn wait_for_last_frame(&mut self) -> bool {
        if self.last_shown_frame.take().is_none_or(|shown| shown.elapsed() > ONE_REFRESH) {
            return false;
        }
        if unsafe { DwmFlush() }.is_err() {
            std::thread::sleep(Duration::from_millis(4));
        }
        true
    }

    fn run_frame(&mut self) {
        self.next_frame = None;
        if !self.app.is_shown() {
            let input = self.take_input();
            let output = self.ctx.run_logic(&input, |ctx| self.app.logic(ctx));
            self.kept_input = input;
            self.events_to_egui.handle_platform_output(&self.window, output.platform_output);
            if !self.app.is_shown() {
                return;
            }
        }
        self.draw_frame();
    }

    /// Starts or stops drawing on the graphics card as the setting asks. A failure is shown
    /// under the setting, and not retried until it is turned on again.
    fn follow_hardware_acceleration(&mut self) {
        if !self.app.wants_graphics_card() {
            self.gpu = None;
            self.app.graphics_card_problem = None;
        } else if self.gpu.is_none() && self.app.graphics_card_problem.is_none() {
            match GpuPicture::new(&self.window, self.hwnd, &self.painter) {
                Ok(gpu) => self.gpu = Some(gpu),
                Err(error) => {
                    event_log::write(format_args!("hardware acceleration failed: {error}"));
                    self.app.graphics_card_problem = Some("Not available on this computer".into());
                }
            }
        }
    }

    fn take_input(&mut self) -> egui::RawInput {
        let mut input = std::mem::take(&mut self.kept_input);
        input.append(self.events_to_egui.take_egui_input(&self.window));
        let window = ViewportInfo { native_pixels_per_point: Some(self.window.scale_factor() as f32), ..Default::default() };
        input.viewports.insert(ViewportId::ROOT, window);
        self.app.adjust_input(&self.ctx, &mut input);
        input
    }

    fn draw_frame(&mut self) {
        let input = self.take_input();
        let PhysicalSize { width, height } = self.window.inner_size();
        let app = &mut self.app;
        let mut output = self.ctx.run_ui(input, |ui| {
            app.logic(ui.ctx());
            app.draw_frame(ui);
        });
        self.events_to_egui.handle_platform_output(&self.window, output.platform_output);
        for (id, deltas) in output.textures_delta.set.drain() {
            for delta in deltas {
                self.painter.set_texture(id, &delta);
                if let Some(gpu) = &mut self.gpu {
                    gpu.set_texture(id, &delta);
                }
            }
        }
        if self.app.is_shown() {
            self.follow_hardware_acceleration();
            let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
            if let Some(gpu) = &mut self.gpu {
                let clip = self.app.window_clip(&self.ctx);
                if let Err(problem) = gpu.show([width, height], output.pixels_per_point, &primitives, clip) {
                    event_log::write(format_args!("hardware acceleration stopped: {problem}"));
                    self.app.graphics_card_problem = Some("The graphics card stopped responding".into());
                    self.gpu = None;
                }
            }
            if self.gpu.is_none() {
                let painter = &self.painter;
                let shown = self.picture.show(self.hwnd, width as usize, height as usize, |picture| {
                    painter.paint(picture, output.pixels_per_point, &primitives);
                });
                if let Err(error) = shown {
                    event_log::write(format_args!("Windows refused the window's picture: {error}"));
                }
            }
            step_times::ended("picture handed to Windows");
            self.last_shown_frame = Some(Instant::now());
            self.app.frame_shown(&self.ctx);
        }
        for id in output.textures_delta.free.drain() {
            self.painter.free_texture(id);
            if let Some(gpu) = &mut self.gpu {
                gpu.free_texture(id);
            }
        }
        for (_, viewport) in output.viewport_output {
            for command in viewport.commands {
                if let ViewportCommand::InnerSize(size) = command {
                    let _ = self.window.request_inner_size(LogicalSize::new(size.x, size.y));
                }
            }
            if let Some(when) = Instant::now().checked_add(viewport.repaint_delay) {
                self.schedule_frame(when);
            }
        }
    }
}
