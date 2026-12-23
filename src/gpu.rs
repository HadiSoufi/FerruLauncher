//! Draws the launcher's frames on the graphics card, through OpenGL: the Hardware
//! acceleration setting. The rest of the time `painter` and `layered` draw them.
//! A window drawn this way is not layered, so clicks beside the shapes reach the windows
//! behind only because the window is clipped to its shapes.

use crate::{glass::RoundedRect, painter::Painter, step_times, window};
use egui::{ClippedPrimitive, TextureId, epaint::ImageDelta};
use egui_glow::glow;
use glutin::{
    config::ConfigTemplateBuilder,
    context::{ContextAttributesBuilder, PossiblyCurrentContext},
    display::{Display, DisplayApiPreference},
    prelude::*,
    surface::{Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface},
};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::{ffi::CString, num::NonZeroU32, sync::Arc};
use windows::Win32::Foundation::HWND;

pub struct GpuPicture {
    hwnd: HWND,
    painter: egui_glow::Painter,
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
    /// What the window is clipped to, in pixels.
    clip: Vec<RoundedRect>,
}

impl GpuPicture {
    /// Takes the window over from `layered`, with the textures `painter` holds. On failure
    /// the window is as it was.
    pub fn new(window: &winit::window::Window, hwnd: HWND, painter: &Painter) -> Result<Self, Box<dyn std::error::Error>> {
        window::clip_to_shapes(hwnd, &[]);
        window::set_layered(hwnd, false);
        window::set_clear_pixels_see_through(hwnd, true);
        Self::start_opengl(window, hwnd, painter).inspect_err(|_| give_window_back(hwnd))
    }

    fn start_opengl(window: &winit::window::Window, hwnd: HWND, painter: &Painter) -> Result<Self, Box<dyn std::error::Error>> {
        let window_handle = window.window_handle()?.as_raw();
        let size = window.inner_size();
        let side = |pixels: u32| NonZeroU32::new(pixels).unwrap_or(NonZeroU32::MIN);
        // SAFETY: the handles are the launcher window's, which lives until the program ends.
        unsafe {
            let display = Display::new(window.display_handle()?.as_raw(), DisplayApiPreference::Wgl(Some(window_handle)))?;
            let template = ConfigTemplateBuilder::new()
                .with_depth_size(0)
                .with_stencil_size(0)
                .with_transparency(true)
                .compatible_with_native_window(window_handle)
                .build();
            let config = display.find_configs(template)?.next().ok_or("no OpenGL format fits the window")?;
            let context = display.create_context(&config, &ContextAttributesBuilder::new().build(Some(window_handle)))?;
            let surface_attributes = SurfaceAttributesBuilder::<WindowSurface>::new().build(window_handle, side(size.width), side(size.height));
            let surface = display.create_window_surface(&config, &surface_attributes)?;
            let context = context.make_current(&surface)?;
            // `event_loop` paces the frames itself.
            let _ = surface.set_swap_interval(&context, SwapInterval::DontWait);
            let functions = glow::Context::from_loader_function(|name| {
                CString::new(name).map_or(std::ptr::null(), |name| display.get_proc_address(&name))
            });
            let mut opengl = egui_glow::Painter::new(Arc::new(functions), "", None, true)?;
            for (id, texture) in painter.textures() {
                opengl.set_texture(id, &texture);
            }
            Ok(Self { hwnd, painter: opengl, surface, context, clip: Vec::new() })
        }
    }

    pub fn set_texture(&mut self, id: TextureId, delta: &ImageDelta) {
        self.painter.set_texture(id, delta);
    }

    pub fn free_texture(&mut self, id: TextureId) {
        self.painter.free_texture(id);
    }

    /// Paints a frame and clips the window to `clip`. A hidden window is shown first, clipped
    /// to nothing, since a frame painted into a hidden window is lost.
    pub fn show(
        &mut self,
        [width, height]: [u32; 2],
        pixels_per_point: f32,
        primitives: &[ClippedPrimitive],
        clip: Vec<RoundedRect>,
    ) -> Result<(), glutin::error::Error> {
        if !window::is_visible(self.hwnd) {
            self.clip_to(Vec::new());
            window::set_visible_without_activating(self.hwnd, true);
            step_times::ended("window shown");
        }
        self.painter.clear([width, height], [0.0; 4]);
        self.painter.paint_primitives([width, height], pixels_per_point, primitives);
        let swapped = self.surface.swap_buffers(&self.context);
        self.clip_to(clip);
        swapped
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
        self.painter.destroy();
        give_window_back(self.hwnd);
    }
}

/// Makes the window ready for `layered` again.
fn give_window_back(hwnd: HWND) {
    window::set_clear_pixels_see_through(hwnd, false);
    window::set_layered(hwnd, true);
    window::stop_clipping(hwnd);
}
