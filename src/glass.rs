//! The blurred backdrop behind the launcher's rounded shapes, in a second window kept just
//! beneath the launcher's (compositor visuals draw above a window's own pixels). Each shape is
//! a container clipped to it, holding the host backdrop brush and the tint above it.

use crate::window;
use windows::{
    System::DispatcherQueueController,
    UI::Composition::{
        CompositionBrush, CompositionColorBrush, CompositionRoundedRectangleGeometry, Compositor,
        ContainerVisual, Desktop::DesktopWindowTarget,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Dwm::DWMWA_USE_HOSTBACKDROPBRUSH,
        System::{
            LibraryLoader::GetModuleHandleW,
            WinRT::{
                Composition::ICompositorDesktopInterop, CreateDispatcherQueueController, DQTAT_COM_NONE,
                DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
            },
        },
        UI::{
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, RegisterClassW, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_SHOWWINDOW,
                LWA_ALPHA, SetLayeredWindowAttributes, SetWindowPos, WINDOW_EX_STYLE, WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, Result, w},
};
use windows_numerics::{Vector2, Vector3};

/// A rounded rectangle in physical pixels, relative to the window's client area.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RoundedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
}

/// The tint laid over the blur, as straight (not premultiplied) RGBA.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Tint {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

struct Pane {
    /// Clipped to `outline`; holds the blur and the tint, each filling it.
    container: ContainerVisual,
    outline: CompositionRoundedRectangleGeometry,
}

pub struct Glass {
    backdrop_window: HWND,
    /// Runs the compositor's work on the UI thread; must outlive the compositor.
    _dispatcher: DispatcherQueueController,
    compositor: Compositor,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    backdrop: CompositionBrush,
    tint_brush: CompositionColorBrush,
    panes: Vec<Pane>,
    /// What the panes currently show, so unchanged frames send nothing.
    shown: Vec<RoundedRect>,
    shown_tint: Tint,
    shown_opacity: f32,
}

impl Glass {
    /// Creates the glass window under `launcher`. Call on the thread that owns
    /// `launcher`, which must run a message loop.
    pub fn new(launcher: HWND) -> Result<Self> {
        let backdrop_window = create_backdrop_window()?;
        unsafe {
            SetWindowSubclass(launcher, Some(follow_launcher), FOLLOW_SUBCLASS_ID, backdrop_window.0 as usize).ok()?;
        }
        let options = DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        };
        let dispatcher = unsafe { CreateDispatcherQueueController(options)? };
        let compositor = Compositor::new()?;
        let interop: ICompositorDesktopInterop = compositor.cast()?;
        let target = unsafe { interop.CreateDesktopWindowTarget(backdrop_window, true)? };
        let root = compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let backdrop: CompositionBrush = compositor.CreateHostBackdropBrush()?.cast()?;
        let tint_brush = compositor.CreateColorBrushWithColor(windows::UI::Color::default())?;
        Ok(Self {
            backdrop_window,
            _dispatcher: dispatcher,
            compositor,
            _target: target,
            root,
            backdrop,
            tint_brush,
            panes: Vec::new(),
            shown: Vec::new(),
            shown_tint: Tint::default(),
            shown_opacity: 1.0,
        })
    }

    /// The window under the launcher that shows the glass.
    pub fn window(&self) -> HWND {
        self.backdrop_window
    }

    /// Shows glass behind exactly these shapes, and nowhere else.
    pub fn set_shapes(&mut self, shapes: &[RoundedRect], tint: Tint) {
        if shapes == self.shown.as_slice() && tint == self.shown_tint {
            return;
        }
        if self.try_set_shapes(shapes, tint).is_ok() {
            self.shown = shapes.to_vec();
            self.shown_tint = tint;
        }
    }

    /// How opaque all the glass is, from 0 to 1 (it fades in with the launcher).
    pub fn set_opacity(&mut self, opacity: f32) {
        if opacity != self.shown_opacity && self.root.SetOpacity(opacity).is_ok() {
            self.shown_opacity = opacity;
        }
    }

    /// Shows no glass.
    pub fn clear(&mut self) {
        self.set_shapes(&[], self.shown_tint);
    }

    fn try_set_shapes(&mut self, shapes: &[RoundedRect], tint: Tint) -> Result<()> {
        if tint != self.shown_tint {
            self.tint_brush.SetColor(windows::UI::Color { A: tint.a, R: tint.r, G: tint.g, B: tint.b })?;
        }
        let whole = Vector2 { x: 1.0, y: 1.0 };
        while self.panes.len() < shapes.len() {
            let container = self.compositor.CreateContainerVisual()?;
            let outline = self.compositor.CreateRoundedRectangleGeometry()?;
            container.SetClip(&self.compositor.CreateGeometricClipWithGeometry(&outline)?)?;
            for brush in [&self.backdrop, &self.tint_brush.cast()?] {
                let layer = self.compositor.CreateSpriteVisual()?;
                layer.SetBrush(brush)?;
                layer.SetRelativeSizeAdjustment(whole)?;
                container.Children()?.InsertAtTop(&layer)?;
            }
            self.root.Children()?.InsertAtTop(&container)?;
            self.panes.push(Pane { container, outline });
        }
        for (index, pane) in self.panes.iter().enumerate() {
            match shapes.get(index) {
                Some(shape) => {
                    let size = Vector2 { x: shape.width, y: shape.height };
                    pane.container.SetOffset(Vector3 { x: shape.x, y: shape.y, z: 0.0 })?;
                    pane.container.SetSize(size)?;
                    pane.outline.SetSize(size)?;
                    pane.outline.SetCornerRadius(Vector2 { x: shape.corner_radius, y: shape.corner_radius })?;
                    pane.container.SetIsVisible(true)?;
                }
                None => pane.container.SetIsVisible(false)?,
            }
        }
        Ok(())
    }
}

const FOLLOW_SUBCLASS_ID: usize = 2;

unsafe extern "system" fn backdrop_window_procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// A borderless window with no pixels of its own (no redirection bitmap), which never
/// takes focus, stays out of Alt+Tab and lets every click through (layered and transparent).
fn create_backdrop_window() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(backdrop_window_procedure), hInstance: instance.into(), lpszClassName: w!("FerruLauncherGlass"), ..Default::default() };
        RegisterClassW(&class);
        let ex_style: WINDOW_EX_STYLE =
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT;
        let hwnd = CreateWindowExW(ex_style, w!("FerruLauncherGlass"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance.into()), None)?;
        // A layered window stays invisible until its opacity is set.
        SetLayeredWindowAttributes(hwnd, Default::default(), 255, LWA_ALPHA)?;
        window::set_attribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &BOOL(1));
        window::remove_dwm_border(hwnd);
        window::turn_off_animations(hwnd);
        Ok(hwnd)
    }
}

/// Subclasses the launcher window: after it moves, resizes, shows, hides or changes place
/// in the z-order, puts the backdrop window directly beneath it with the same rectangle and visibility.
unsafe extern "system" fn follow_launcher(
    launcher: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    backdrop_window: usize,
) -> LRESULT {
    if message == WM_WINDOWPOSCHANGED {
        let (x, y, width, height) = window::screen_rect(launcher);
        let visibility = if window::is_visible(launcher) { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
        unsafe {
            let _ = SetWindowPos(HWND(backdrop_window as *mut _), Some(launcher), x, y, width, height, SWP_NOACTIVATE | visibility);
        }
    }
    unsafe { DefSubclassProc(launcher, message, wparam, lparam) }
}
