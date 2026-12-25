//! Win32 operations on the launcher's own window that winit does not offer:
//! turning off DWM's frame, clipping the window to its shapes, keeping it out of Alt+Tab,
//! placing it, and taking keyboard focus from whichever app has it.

use crate::glass::RoundedRect;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMSBT_NONE, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
                DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
                DWMWINDOWATTRIBUTE, DwmEnableBlurBehindWindow, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CombineRgn, CreateCompatibleDC,
                CreateDIBSection, CreateRectRgn, CreateRoundRectRgn, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
                GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
                RGN_OR, ReleaseDC, SRCCOPY, SelectObject, SetWindowRgn,
            },
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Threading::{AttachThreadInput, GetCurrentThreadId},
        },
        UI::{
            Controls::MARGINS,
            Input::{
                RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices,
                KeyboardAndMouse::{
                GetAsyncKeyState, GetFocus, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, SetFocus, VK_LWIN, VK_MENU, VK_RWIN,
                },
            },
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::{
                BringWindowToTop, GWL_EXSTYLE, GWL_STYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
                GetWindowRect, GetWindowThreadProcessId, HTCLIENT, HTNOWHERE, HTTRANSPARENT, HWND_TOPMOST,
                IsWindowVisible, LWA_ALPHA, SPI_GETCLIENTAREAANIMATION, STYLESTRUCT, SW_HIDE, SW_SHOWNOACTIVATE,
                SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
                SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                SystemParametersInfoW, WM_CHAR,
                WM_KEYDOWN, WM_KEYUP, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCPAINT, WM_STYLECHANGING,
                WM_SYSCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
            },
        },
    },
    core::{BOOL, s, w},
};

/// Fraction of the monitor's height above the window's top edge.
const TOP_OFFSET_FRACTION: f32 = 0.22;

pub fn hwnd_from(handle: &impl HasWindowHandle) -> Option<HWND> {
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

pub(crate) fn set_attribute<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attribute, value as *const T as *const _, std::mem::size_of::<T>() as u32);
    }
}

/// No rounded corners and no 1px border.
pub(crate) fn remove_dwm_border(hwnd: HWND) {
    set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND);
    set_attribute(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
}

/// Turns off everything DWM would draw for the window, so only what the launcher draws is
/// visible. Call after `make_launcher_window`: shell mods such as Windhawk's restyle windows
/// that have a caption and a system menu.
pub fn turn_off_dwm_frame(hwnd: HWND) {
    remove_dwm_border(hwnd);
    set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_NONE);
    turn_off_animations(hwnd);
    turn_off_accent_blur(hwnd);
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS::default());
    }
}

/// Windows' "Animation effects" setting (Accessibility > Visual effects).
pub fn animations_enabled() -> bool {
    let mut enabled = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut enabled as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    enabled.as_bool()
}

/// Stops DWM animating the window when it is shown or hidden.
pub fn turn_off_animations(hwnd: HWND) {
    set_attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &BOOL(1));
}

/// Sets the window's accent policy (undocumented, user32's SetWindowCompositionAttribute)
/// to "disabled".
fn turn_off_accent_blur(hwnd: HWND) {
    const ACCENT_POLICY_ATTRIBUTE: u32 = 19;
    const ACCENT_DISABLED: u32 = 0;
    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        gradient_colour: u32,
        animation_id: u32,
    }
    #[repr(C)]
    struct CompositionAttribute {
        attribute: u32,
        data: *mut core::ffi::c_void,
        size: usize,
    }
    type SetWindowCompositionAttribute = unsafe extern "system" fn(HWND, *mut CompositionAttribute) -> BOOL;
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return };
        let Some(function) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return };
        let set_composition_attribute: SetWindowCompositionAttribute = std::mem::transmute(function);
        let mut policy = AccentPolicy { state: ACCENT_DISABLED, flags: 0, gradient_colour: 0, animation_id: 0 };
        let mut attribute = CompositionAttribute {
            attribute: ACCENT_POLICY_ATTRIBUTE,
            data: &mut policy as *mut AccentPolicy as *mut _,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = set_composition_attribute(hwnd, &mut attribute);
    }
}

/// The window exists only inside these shapes (a window region), so clicks elsewhere go to
/// the windows behind. Each shape is grown by `GROWTH` pixels, as a region's hard edges and
/// CreateRoundRectRgn's rough corners would cut egui's anti-aliased edge.
pub fn clip_to_shapes(hwnd: HWND, shapes: &[RoundedRect]) {
    const GROWTH: f32 = 3.0;
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        for shape in shapes {
            let left = (shape.x - GROWTH).floor() as i32;
            let top = (shape.y - GROWTH).floor() as i32;
            // The region excludes its right and bottom edges.
            let right = (shape.x + shape.width + GROWTH).ceil() as i32 + 1;
            let bottom = (shape.y + shape.height + GROWTH).ceil() as i32 + 1;
            let diameter = ((shape.corner_radius + GROWTH) * 2.0).round() as i32;
            let piece = CreateRoundRectRgn(left, top, right, bottom, diameter, diameter);
            CombineRgn(Some(region), Some(region), Some(piece), RGN_OR);
            let _ = DeleteObject(piece.into());
        }
        // On success the system owns the region.
        if SetWindowRgn(hwnd, Some(region), true) == 0 {
            let _ = DeleteObject(region.into());
        }
    }
}

/// Gives the window back the parts `clip_to_shapes` took away.
pub fn stop_clipping(hwnd: HWND) {
    unsafe {
        SetWindowRgn(hwnd, None, true);
    }
}

/// Whether `frameless_filter` keeps the window layered: always, except within
/// `restart_layering`.
static LAYERED: AtomicBool = AtomicBool::new(true);

/// Makes the window show the whole pictures it is handed (`layered`).
pub fn show_pictures(hwnd: HWND) {
    restart_layering(hwnd);
}

/// Makes the window show what the graphics card draws into it (`gpu`). It stays layered:
/// into a window that is not, NVIDIA's driver may draw through Direct3D, which leaves it
/// without see-through pixels and unable to show a picture again.
pub fn show_drawing(hwnd: HWND) {
    restart_layering(hwnd);
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    }
}

/// A layered window takes either pictures or drawing, whichever comes first, until it stops
/// being layered.
fn restart_layering(hwnd: HWND) {
    unsafe {
        for layered in [false, true] {
            LAYERED.store(layered, Ordering::Relaxed);
            // Writing the style back sends it through `frameless_filter`, which applies this.
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
        }
        // The change drops the window behind the others.
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

/// Shows what is behind the window through the clear pixels the graphics card draws: DWM's
/// blur-behind over an empty area, which on Windows 11 blurs nothing.
pub fn set_clear_pixels_see_through(hwnd: HWND, see_through: bool) {
    unsafe {
        let nowhere = CreateRectRgn(0, 0, -1, -1);
        let blur = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION, fEnable: see_through.into(), hRgnBlur: nowhere, ..Default::default() };
        let _ = DwmEnableBlurBehindWindow(hwnd, &blur);
        let _ = DeleteObject(nowhere.into());
    }
}

/// Window styles the launcher never has: the caption (title bar and border), the system
/// menu and the minimize/maximize boxes, which DWM would draw over the content.
const FORBIDDEN_STYLES: u32 = WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
/// winit makes an overlapped window, which Windows treats as having a title bar whatever
/// its other styles say.
const REQUIRED_STYLES: u32 = WS_POPUP.0;

/// Undocumented: asks DefWindowProc to draw the caption.
const WM_NCUAHDRAWCAPTION: u32 = 0x00AE;
/// Undocumented: asks DefWindowProc to draw the frame.
const WM_NCUAHDRAWFRAME: u32 = 0x00AF;

/// Set when a key reached the window while it was in front without keyboard focus.
static KEY_WITHOUT_FOCUS: AtomicBool = AtomicBool::new(false);
/// A key message's lparam bit for Alt held down (its "context code").
const ALT_HELD: isize = 1 << 29;

/// Whether a key has reached the window while it was in front without keyboard focus,
/// since the last call.
pub fn take_key_without_focus() -> bool {
    KEY_WITHOUT_FOCUS.swap(false, Ordering::Relaxed)
}

/// Gives the window keyboard focus if it lacks it; returns whether it had to. A window in
/// front without focus gets every key as a system key, and DefWindowProc answers a system
/// character typed without Alt with a beep.
pub fn take_keyboard_focus(hwnd: HWND) -> bool {
    unsafe {
        if GetFocus() == hwnd {
            return false;
        }
        let _ = SetFocus(Some(hwnd));
        true
    }
}

/// Runs ahead of winit's window procedure and keeps the window frameless: it filters every
/// style change, makes the whole window client area, and keeps DefWindowProc from painting a frame.
unsafe extern "system" fn frameless_filter(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    never_activate: usize,
) -> LRESULT {
    let pass_on = |message, lparam| unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    match message {
        // Leaving the proposed window rectangle as it is makes it the client rectangle.
        WM_NCCALCSIZE if wparam.0 != 0 => LRESULT(0),
        WM_NCPAINT | WM_NCUAHDRAWCAPTION | WM_NCUAHDRAWFRAME => LRESULT(0),
        // lparam -1 keeps DefWindowProc from repainting the frame; winit reads only wparam.
        WM_NCACTIVATE => pass_on(message, LPARAM(-1)),
        WM_NCHITTEST => {
            let answer = pass_on(message, lparam);
            let content = [HTCLIENT as isize, HTNOWHERE as isize, HTTRANSPARENT as isize];
            if content.contains(&answer.0) { answer } else { LRESULT(HTCLIENT as isize) }
        }
        // A system key without Alt is F10, or any key while the window is in front without
        // focus. It goes on as a plain key, so DefWindowProc does not beep for its character.
        WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCHAR if lparam.0 & ALT_HELD == 0 => {
            if take_keyboard_focus(hwnd) {
                KEY_WITHOUT_FOCUS.store(true, Ordering::Relaxed);
            }
            let plain = match message {
                WM_SYSKEYDOWN => WM_KEYDOWN,
                WM_SYSKEYUP => WM_KEYUP,
                _ => WM_CHAR,
            };
            pass_on(plain, lparam)
        }
        WM_STYLECHANGING => {
            let change = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
            let which = wparam.0 as i32;
            if which == GWL_STYLE.0 {
                change.styleNew = (change.styleNew & !FORBIDDEN_STYLES) | REQUIRED_STYLES;
            } else if which == GWL_EXSTYLE.0 {
                change.styleNew = (change.styleNew | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0 & !WS_EX_LAYERED.0;
                if LAYERED.load(Ordering::Relaxed) {
                    change.styleNew |= WS_EX_LAYERED.0;
                }
                if never_activate == 1 {
                    change.styleNew |= WS_EX_NOACTIVATE.0;
                }
            }
            pass_on(message, lparam)
        }
        _ => pass_on(message, lparam),
    }
}

/// Installs `frameless_filter` and applies it to the window's current styles. With
/// `never_activate` the window also keeps WS_EX_NOACTIVATE, so it cannot take focus.
pub fn make_launcher_window(hwnd: HWND, never_activate: bool) {
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(frameless_filter), 1, usize::from(never_activate));
        // Writing the styles back sends them through the filter.
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
        SetWindowLongPtrW(hwnd, GWL_STYLE, GetWindowLongPtrW(hwnd, GWL_STYLE));
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

/// Puts the window's top-left corner at screen pixel (x, y), above other windows.
pub fn place_at(hwnd: HWND, (x, y): (i32, i32)) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// The window's rectangle on screen, in pixels: left, top, width, height.
pub fn screen_rect(hwnd: HWND) -> (i32, i32, i32, i32) {
    let mut rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    (rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top)
}

pub fn is_visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() }
}

/// Shows or hides the window without making it the foreground window.
pub fn set_visible_without_activating(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool().then_some(info)
}

/// Centres the window horizontally on the monitor under the mouse cursor, near the top.
/// The window's top is `space_above` pixels higher, for content drawn above that line.
pub fn place_on_cursor_monitor(hwnd: HWND, space_above: i32) {
    let mut cursor = POINT::default();
    let monitor = unsafe {
        let _ = GetCursorPos(&mut cursor);
        MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
    };
    let Some(info) = monitor_info(monitor) else { return };
    let work = info.rcWork;
    let (_, _, window_width, _) = screen_rect(hwnd);
    let x = work.left + ((work.right - work.left) - window_width) / 2;
    let y = (work.top + ((work.bottom - work.top) as f32 * TOP_OFFSET_FRACTION) as i32 - space_above).max(work.top);
    place_at(hwnd, (x, y));
}

/// Grey level (0–255) as the eye weighs red, green and blue.
pub fn brightness([r, g, b]: [u8; 3]) -> f32 {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

/// How bright the screen is behind an area, as grey levels from 0 to 255.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrightnessBehind {
    /// Mean brightness of the darkest cell.
    pub darkest: f32,
    /// Mean brightness of the brightest cell.
    pub brightest: f32,
}

/// Side of the square cells `brightness_behind` averages over, in pixels; about the
/// glass's blur size, so a cell's mean is close to what the glass shows there.
const BRIGHTNESS_CELL_PIXELS: usize = 40;

/// Reads the screen behind the window from `from_top` pixels below its top edge,
/// `height` pixels down (cut off at the bottom of its monitor). The launcher must be
/// hidden or clipped to nothing, or it would read itself.
pub fn brightness_behind(hwnd: HWND, from_top: i32, height: i32) -> Option<BrightnessBehind> {
    const EVERY_NTH_PIXEL: usize = 4;
    let (left, window_top, width, _) = screen_rect(hwnd);
    let top = window_top + from_top;
    let monitor_bottom = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })?.rcMonitor.bottom;
    let height = height.min(monitor_bottom - top);
    if width <= 0 || height <= 0 {
        return None;
    }
    let pixels = read_screen(left, top, width, height)?;
    let brightness_at = |x: i32, y: i32| {
        let i = ((y * width + x) * 4) as usize;
        brightness([pixels[i + 2], pixels[i + 1], pixels[i]])
    };
    let mut result: Option<BrightnessBehind> = None;
    for cell_top in (0..height).step_by(BRIGHTNESS_CELL_PIXELS) {
        for cell_left in (0..width).step_by(BRIGHTNESS_CELL_PIXELS) {
            let (mut sum, mut count) = (0.0, 0.0);
            for y in (cell_top..(cell_top + BRIGHTNESS_CELL_PIXELS as i32).min(height)).step_by(EVERY_NTH_PIXEL) {
                for x in (cell_left..(cell_left + BRIGHTNESS_CELL_PIXELS as i32).min(width)).step_by(EVERY_NTH_PIXEL) {
                    sum += brightness_at(x, y);
                    count += 1.0;
                }
            }
            let mean = sum / count;
            let range = result.get_or_insert(BrightnessBehind { darkest: mean, brightest: mean });
            range.darkest = range.darkest.min(mean);
            range.brightest = range.brightest.max(mean);
        }
    }
    result
}

/// A 32-bit bitmap's description, rows from the top down.
pub(crate) fn top_down_bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The screen's pixels in a rectangle, as rows of blue, green, red, unused bytes.
fn read_screen(left: i32, top: i32, width: i32, height: i32) -> Option<Vec<u8>> {
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits = std::ptr::null_mut();
        let mut pixels = None;
        if let Ok(bitmap) = CreateDIBSection(Some(memory), &top_down_bitmap_info(width, height), DIB_RGB_COLORS, &mut bits, None, 0) {
            let previous = SelectObject(memory, bitmap.into());
            if BitBlt(memory, 0, 0, width, height, Some(screen), left, top, SRCCOPY | CAPTUREBLT).is_ok() && !bits.is_null() {
                pixels = Some(std::slice::from_raw_parts(bits as *const u8, (width * height * 4) as usize).to_vec());
            }
            SelectObject(memory, previous);
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        pixels
    }
}

/// The HID usage page and usage that name keyboards, for raw input.
const GENERIC_DESKTOP_USAGE_PAGE: u16 = 1;
const KEYBOARD_USAGE: u16 = 6;

/// Takes the process off raw keyboard input, which winit signs every program up for and
/// the launcher does not use. While a program signed up for it is in front, Windows opens
/// Start for a Win tap that the keyboard hook swallowed. Returns whether Windows agreed.
pub fn stop_raw_keyboard_input() -> bool {
    let keyboard = RAWINPUTDEVICE {
        usUsagePage: GENERIC_DESKTOP_USAGE_PAGE,
        usUsage: KEYBOARD_USAGE,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: HWND::default(),
    };
    unsafe { RegisterRawInputDevices(&[keyboard], std::mem::size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}

/// How `take_focus` went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusResult {
    AlreadyInFront,
    TookWithAttachedInput,
    TookWithAltHeld,
    Refused,
}

impl FocusResult {
    pub fn label(self) -> &'static str {
        match self {
            Self::AlreadyInFront => "was already in front",
            Self::TookWithAttachedInput => "came to the front with attached input",
            Self::TookWithAltHeld => "came to the front with Alt held",
            Self::Refused => "was refused by Windows",
        }
    }
}

/// The window in front, which has keyboard focus (or a child of it does).
pub fn foreground_window() -> HWND {
    unsafe { GetForegroundWindow() }
}

/// Brings the window to the front with keyboard focus, through the foreground thread's input
/// and then, if `allow_alt`, with Alt held (a refused Alt can open the front window's menu bar).
pub fn take_focus(hwnd: HWND, allow_alt: bool) -> FocusResult {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground == hwnd {
            return FocusResult::AlreadyInFront;
        }
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        let our_thread = GetCurrentThreadId();
        let attached = foreground_thread != 0
            && foreground_thread != our_thread
            && AttachThreadInput(our_thread, foreground_thread, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        // While attached, so that the focus is still this window's once they separate.
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(our_thread, foreground_thread, false);
        }
        if GetForegroundWindow() == hwnd {
            return FocusResult::TookWithAttachedInput;
        }
        if allow_alt {
            crate::hotkey::send_keys([(VK_MENU.0, KEYBD_EVENT_FLAGS(0))]);
            let _ = SetForegroundWindow(hwnd);
            crate::hotkey::send_keys([(VK_MENU.0, KEYEVENTF_KEYUP)]);
        }
        if GetForegroundWindow() == hwnd { FocusResult::TookWithAltHeld } else { FocusResult::Refused }
    }
}

/// Whether either Windows key is down now.
pub fn windows_key_is_down() -> bool {
    // The high bit (a negative value) means the key is down now.
    crate::hotkey::windows_key_held()
        || unsafe { GetAsyncKeyState(VK_LWIN.0 as i32) < 0 || GetAsyncKeyState(VK_RWIN.0 as i32) < 0 }
}
