//! Draws the launcher's frames on the graphics card, through Vulkan: the Hardware
//! acceleration setting. The rest of the time `painter` and `layered` draw them.
//! A window drawn this way takes clicks on its clear pixels too, so clicks beside the shapes
//! reach the windows behind only because the window is clipped to its shapes.

use crate::{event_log, glass::RoundedRect, painter::Painter, step_times, window};
use egui::{ClippedPrimitive, TextureId, epaint::ImageDelta};
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use wgpu::{CompositeAlphaMode, CurrentSurfaceTexture, PresentMode, SurfaceConfiguration, TextureFormat};
use windows::Win32::Foundation::HWND;

pub struct GpuPicture {
    hwnd: HWND,
    renderer: Renderer,
    surface: wgpu::Surface<'static>,
    surface_settings: SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Set by wgpu's error callback, which can run at any call to it.
    failed: Arc<AtomicBool>,
    /// What the window is clipped to, in pixels.
    clip: Vec<RoundedRect>,
}

impl GpuPicture {
    /// Takes the window over from `layered`, with the textures `painter` holds. On failure
    /// the window is as it was.
    pub fn new(window: &winit::window::Window, hwnd: HWND, painter: &Painter) -> Result<Self, Box<dyn Error>> {
        window::clip_to_shapes(hwnd, &[]);
        window::show_drawing(hwnd);
        window::set_clear_pixels_see_through(hwnd, true);
        let mut started = Self::start_vulkan(window, hwnd, painter).inspect_err(|_| give_window_back(hwnd))?;
        started.try_out()?;
        Ok(started)
    }

    /// Presents an empty frame and sets the surface up again, as a new window size does. The
    /// first frame takes NVIDIA's driver half a second, and a driver may offer see-through
    /// windows only until then.
    fn try_out(&mut self) -> Result<(), &'static str> {
        let size = [self.surface_settings.width, self.surface_settings.height];
        self.paint(size, 1.0, &[])?;
        self.surface.configure(&self.device, &self.surface_settings);
        self.any_error()
    }

    fn start_vulkan(window: &winit::window::Window, hwnd: HWND, painter: &Painter) -> Result<Self, Box<dyn Error>> {
        let mut vulkan_only = wgpu::InstanceDescriptor::new_without_display_handle();
        vulkan_only.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(vulkan_only);
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(window.display_handle()?.as_raw()),
            raw_window_handle: window.window_handle()?.as_raw(),
        };
        // SAFETY: the handles are the launcher window's, which lives until the program ends.
        let surface = unsafe { instance.create_surface_unsafe(target)? };

        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let fits_window = wgpu::RequestAdapterOptions { compatible_surface: Some(&surface), ..Default::default() };
        let adapter = runtime.block_on(instance.request_adapter(&fits_window))?;
        let light_on_memory = wgpu::DeviceDescriptor { memory_hints: wgpu::MemoryHints::MemoryUsage, ..Default::default() };
        let (device, queue) = runtime.block_on(adapter.request_device(&light_on_memory))?;
        let failed = Arc::new(AtomicBool::new(false));
        device.on_uncaptured_error(Arc::new({
            let failed = failed.clone();
            move |error: wgpu::Error| {
                if !failed.swap(true, Ordering::Relaxed) {
                    event_log::write(format_args!("graphics card error: {error}"));
                }
            }
        }));

        let able = surface.get_capabilities(&adapter);
        if !able.alpha_modes.contains(&CompositeAlphaMode::PreMultiplied) {
            return Err("the graphics driver has no see-through Vulkan windows".into());
        }
        let size = window.inner_size();
        let mut surface_settings =
            surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).ok_or("Vulkan cannot draw into the window")?;
        // Not an sRGB format: egui blends its colours as they are.
        surface_settings.format = TextureFormat::Bgra8Unorm;
        surface_settings.alpha_mode = CompositeAlphaMode::PreMultiplied;
        // Neither waits for the monitor's refresh, as `event_loop` paces the frames itself.
        surface_settings.present_mode =
            if able.present_modes.contains(&PresentMode::Mailbox) { PresentMode::Mailbox } else { PresentMode::AutoNoVsync };
        // With 1, each frame waits until the card has finished the one before it.
        surface_settings.desired_maximum_frame_latency = 2;
        surface.configure(&device, &surface_settings);

        let mut renderer = Renderer::new(&device, surface_settings.format, RendererOptions { dithering: true, ..Default::default() });
        for (id, texture) in painter.textures() {
            renderer.update_texture(&device, &queue, id, &texture);
        }
        if failed.load(Ordering::Relaxed) {
            return Err("Vulkan did not start".into());
        }
        Ok(Self { hwnd, renderer, surface, surface_settings, device, queue, failed, clip: Vec::new() })
    }

    pub fn set_texture(&mut self, id: TextureId, delta: &ImageDelta) {
        self.renderer.update_texture(&self.device, &self.queue, id, delta);
    }

    pub fn free_texture(&mut self, id: TextureId) {
        self.renderer.free_texture(&id);
    }

    /// Paints a frame and clips the window to `clip`. A hidden window is shown first, clipped
    /// to nothing, since a frame painted into a hidden window is lost. After an error no
    /// later frame can be counted on.
    pub fn show(
        &mut self,
        size_in_pixels: [u32; 2],
        pixels_per_point: f32,
        primitives: &[ClippedPrimitive],
        clip: Vec<RoundedRect>,
    ) -> Result<(), &'static str> {
        if !window::is_visible(self.hwnd) {
            self.clip_to(Vec::new());
            window::set_visible_without_activating(self.hwnd, true);
            step_times::ended("window shown");
        }
        self.paint(size_in_pixels, pixels_per_point, primitives)?;
        self.clip_to(clip);
        self.any_error()
    }

    fn any_error(&self) -> Result<(), &'static str> {
        if self.failed.load(Ordering::Relaxed) { Err("the graphics card reported an error") } else { Ok(()) }
    }

    fn paint(&mut self, size_in_pixels: [u32; 2], pixels_per_point: f32, primitives: &[ClippedPrimitive]) -> Result<(), &'static str> {
        let frame = self.next_frame(size_in_pixels)?;
        let screen = ScreenDescriptor { size_in_pixels, pixels_per_point };
        let mut commands = self.device.create_command_encoder(&Default::default());
        self.renderer.update_buffers(&self.device, &self.queue, &mut commands, primitives, &screen);
        let view = frame.texture.create_view(&Default::default());
        let cleared_first = wgpu::RenderPassColorAttachment {
            view: &view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
        };
        let pass = wgpu::RenderPassDescriptor { color_attachments: &[Some(cleared_first)], ..Default::default() };
        self.renderer.render(&mut commands.begin_render_pass(&pass).forget_lifetime(), primitives, &screen);
        self.queue.submit([commands.finish()]);
        self.queue.present(frame);
        Ok(())
    }

    fn next_frame(&mut self, [width, height]: [u32; 2]) -> Result<wgpu::SurfaceTexture, &'static str> {
        if [self.surface_settings.width, self.surface_settings.height] != [width, height] {
            (self.surface_settings.width, self.surface_settings.height) = (width, height);
            self.surface.configure(&self.device, &self.surface_settings);
        }
        let mut frame = self.surface.get_current_texture();
        if matches!(frame, CurrentSurfaceTexture::Outdated) {
            self.surface.configure(&self.device, &self.surface_settings);
            frame = self.surface.get_current_texture();
        }
        match frame {
            CurrentSurfaceTexture::Success(frame) | CurrentSurfaceTexture::Suboptimal(frame) => Ok(frame),
            CurrentSurfaceTexture::Timeout => Err("the graphics card took over a second to finish a frame"),
            _ => Err("the graphics card gave no frame to draw into"),
        }
    }

    fn clip_to(&mut self, clip: Vec<RoundedRect>) {
        if clip != self.clip {
            window::clip_to_shapes(self.hwnd, &clip);
            self.clip = clip;
        }
    }
}

impl Drop for GpuPicture {
    fn drop(&mut self) {
        give_window_back(self.hwnd);
    }
}

/// Makes the window ready for `layered` again.
fn give_window_back(hwnd: HWND) {
    window::set_clear_pixels_see_through(hwnd, false);
    window::show_pictures(hwnd);
    window::stop_clipping(hwnd);
}
