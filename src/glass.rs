//! The blurred backdrop behind the launcher's rounded shapes.
//!
//! The glass lives in a second window, kept directly beneath the launcher window with
//! the same position, size and visibility (Windows draws a window's compositor visuals
//! above its own pixels, so they cannot share one window). That window has no pixels
//! of its own, only compositor visuals: each shape is a sprite filled with the host
//! backdrop brush (whatever is behind the window, blurred) and clipped to a rounded
//! rectangle, so the glass has smooth curved edges and everything else stays fully
//! transparent. egui draws the tint and content in the launcher window above it.

use windows::{
    System::DispatcherQueueController,
    UI::Composition::{
        CompositionBrush, CompositionRoundedRectangleGeometry, Compositor, ContainerVisual,
        Desktop::DesktopWindowTarget, SpriteVisual,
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

struct Pane {
    sprite: SpriteVisual,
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
    panes: Vec<Pane>,
    /// What the panes currently show, so unchanged frames send nothing.
    shown: Vec<GlassShape>,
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
        Ok(Self { backdrop_window: backdrop_window, _dispatcher: dispatcher, compositor, _target: target, root, backdrop, panes: Vec::new(), shown: Vec::new() })
    }

    /// Shows glass behind exactly these shapes, and nowhere else.
    /// The window under the launcher that shows the glass.
    pub fn window(&self) -> HWND {
        self.backdrop_window
    }

    pub fn set_shapes(&mut self, shapes: &[GlassShape]) {
        if shapes == self.shown.as_slice() {
            return;
        }
        if self.try_set_shapes(shapes).is_ok() {
            self.shown = shapes.to_vec();
        }
    }

    fn try_set_shapes(&mut self, shapes: &[GlassShape]) -> Result<()> {
        while self.panes.len() < shapes.len() {
            let sprite = self.compositor.CreateSpriteVisual()?;
            sprite.SetBrush(&self.backdrop)?;
            let outline = self.compositor.CreateRoundedRectangleGeometry()?;
            sprite.SetClip(&self.compositor.CreateGeometricClipWithGeometry(&outline)?)?;
            self.root.Children()?.InsertAtTop(&sprite)?;
            self.panes.push(Pane { sprite, outline });
        }
        for (index, pane) in self.panes.iter().enumerate() {
            match shapes.get(index) {
                Some(shape) => {
                    let size = Vector2 { x: shape.width, y: shape.height };
                    pane.sprite.SetOffset(Vector3 { x: shape.x, y: shape.y, z: 0.0 })?;
                    pane.sprite.SetSize(size)?;
                    pane.outline.SetSize(size)?;
                    pane.outline.SetCornerRadius(Vector2 { x: shape.corner_radius, y: shape.corner_radius })?;
                    pane.sprite.SetIsVisible(true)?;
                }
                None => pane.sprite.SetIsVisible(false)?,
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
