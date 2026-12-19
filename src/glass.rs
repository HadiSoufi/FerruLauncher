//! The blurred backdrop behind the launcher's rounded shapes.
//!
//! The glass lives in a second window, kept directly beneath the launcher window with
//! the same position, size and visibility (Windows draws a window's compositor visuals
//! above its own pixels, so they cannot share one window). That window has no pixels
//! of its own, only compositor visuals: each shape is a container clipped to a rounded
//! rectangle, holding a sprite filled with the host backdrop brush (whatever is behind
//! the window, blurred) and a sprite of the tint colour above it. Blur and tint share
//! the clip, so they share one smooth edge, and everything else stays fully
//! transparent. egui draws the outlines and content in the launcher window above it.

use windows::{
    System::DispatcherQueueController,
    UI::Composition::{
        CompositionBrush, CompositionColorBrush, CompositionRoundedRectangleGeometry, Compositor,
        ContainerVisual, Desktop::DesktopWindowTarget,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Dwm::{
            DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_USE_HOSTBACKDROPBRUSH,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
        },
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
                CreateWindowExW, DefWindowProcW, GetWindowRect, IsWindowVisible, RegisterClassW, SWP_HIDEWINDOW,
                SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, WINDOW_EX_STYLE, WM_WINDOWPOSCHANGED, WNDCLASSW,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, Result, w},
};
use windows_numerics::{Vector2, Vector3};

/// A rounded rectangle in physical pixels, relative to the window's client area.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GlassShape {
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
    /// The window under the launcher that shows the glass.
    backdrop_window: HWND,
    /// Runs the compositor's work on the UI thread; must outlive the compositor.
    _dispatcher: DispatcherQueueController,
    compositor: Compositor,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    backdrop: CompositionBrush,
    /// Shared by every pane's tint sprite.
    tint_brush: CompositionColorBrush,
    panes: Vec<Pane>,
    /// What the panes currently show, so unchanged frames send nothing.
    shown: Vec<GlassShape>,
    shown_tint: Tint,
    shown_opacity: f32,
}

impl Glass {
    /// Creates the glass window under `launcher`. Call on the thread that owns
    /// `launcher`, which must run a message loop.
    pub fn new(launcher: HWND) -> Result<Self> {
        let backdrop_window = createbackdrop_window()?;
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
    pub fn set_shapes(&mut self, shapes: &[GlassShape], tint: Tint) {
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

    fn try_set_shapes(&mut self, shapes: &[GlassShape], tint: Tint) -> Result<()> {
        if tint != self.shown_tint {
            self.tint_brush.SetColor(windows::UI::Color { A: tint.a, R: tint.r, G: tint.g, B: tint.b })?;
        }
        let whole = Vector2 { x: 1.0, y: 1.0 };
        while self.panes.len() < shapes.len() {
            let container = self.compositor.CreateContainerVisual()?;
            let outline = self.compositor.CreateRoundedRectangleGeometry()?;
            container.SetClip(&self.compositor.CreateGeometricClipWithGeometry(&outline)?)?;
            let blur = self.compositor.CreateSpriteVisual()?;
            blur.SetBrush(&self.backdrop)?;
            blur.SetRelativeSizeAdjustment(whole)?;
            let tint_layer = self.compositor.CreateSpriteVisual()?;
            tint_layer.SetBrush(&self.tint_brush)?;
            tint_layer.SetRelativeSizeAdjustment(whole)?;
            container.Children()?.InsertAtTop(&blur)?;
            container.Children()?.InsertAtTop(&tint_layer)?;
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

fn set_attribute<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attribute, value as *const T as *const _, std::mem::size_of::<T>() as u32);
    }
}

unsafe extern "system" fn backdrop_window_procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// A borderless window with no pixels of its own (no redirection bitmap), which never
/// takes focus and stays out of Alt+Tab.
fn createbackdrop_window() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(backdrop_window_procedure), hInstance: instance.into(), lpszClassName: w!("LauncherGlass"), ..Default::default() };
        RegisterClassW(&class);
        let ex_style: WINDOW_EX_STYLE = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = CreateWindowExW(ex_style, w!("LauncherGlass"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance.into()), None)?;
        set_attribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &BOOL(1));
        set_attribute::<DWM_WINDOW_CORNER_PREFERENCE>(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND);
        set_attribute::<u32>(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
        crate::window::turn_off_animations(hwnd);
        Ok(hwnd)
    }
}

/// Runs on every message to the launcher window: after it moves, resizes, shows,
/// hides or changes place in the z-order, puts the backdrop window directly beneath
/// it with the same rectangle and visibility.
unsafe extern "system" fn follow_launcher(
    launcher: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    backdrop_window: usize,
) -> LRESULT {
    if message == WM_WINDOWPOSCHANGED {
        unsafe {
            let backdrop_window = HWND(backdrop_window as *mut _);
            let mut rect = RECT::default();
            let _ = GetWindowRect(launcher, &mut rect);
            let visibility = if IsWindowVisible(launcher).as_bool() { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
            let _ = SetWindowPos(
                backdrop_window,
                Some(launcher),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | visibility,
            );
        }
    }
    unsafe { DefSubclassProc(launcher, message, wparam, lparam) }
}
