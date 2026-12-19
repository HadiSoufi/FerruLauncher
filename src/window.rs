//! Win32 operations on the launcher's own window that eframe does not offer:
//! turning off DWM's frame, clipping the window to its shapes, keeping it out of Alt+Tab,
//! placing it, and taking keyboard focus from whichever app has it.

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_NONE, DWMWA_BORDER_COLOR,
                DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TRANSITIONS_FORCEDISABLED,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmExtendFrameIntoClientArea,
                DwmSetWindowAttribute,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CombineRgn, CreateCompatibleDC,
                CreateDIBSection, CreateRectRgn, CreateRoundRectRgn, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
                GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow, RGN_OR,
                ReleaseDC, SRCCOPY, SelectObject, SetWindowRgn,
            },
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Threading::{AttachThreadInput, GetCurrentThreadId},
        },
        UI::{
            Controls::MARGINS,
            Input::KeyboardAndMouse::{
                GetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, SetFocus,
                VK_MENU,
            },
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::{
                BringWindowToTop, GWL_EXSTYLE, GWL_STYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
                GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE,
                SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, STYLESTRUCT,
                SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_NCCALCSIZE, WM_STYLECHANGING, WS_EX_APPWINDOW,
                WS_CAPTION, WS_POPUP, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU,
                HTCLIENT, HTNOWHERE, HTTRANSPARENT, WM_NCACTIVATE, WM_NCHITTEST, WM_NCMOUSEMOVE, WM_NCPAINT,
                WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_SETICON, WM_SETTEXT, WM_SYSCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP,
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

fn set_attribute<T>(hwnd: HWND, attribute: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE, value: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            attribute,
            value as *const T as *const _,
            std::mem::size_of::<T>() as u32,
        );
    }
}

/// Turns off everything DWM would draw for the window (system backdrop, rounded frame
/// corners, the 1px border, an accent blur, a frame extended over the content, the
/// open and close animations) so only what the launcher draws is visible.
///
/// Shell mods such as Windhawk's "Translucent Windows" change new windows that have a
/// caption and a system menu, which winit's windows have when created: an acrylic
/// accent blur over the whole window rectangle (ignoring the window region), and the
/// frame extended over the whole window, where DWM can then draw a title bar.
/// Call after `make_launcher_window`: without the system menu the window no longer
/// qualifies, so those mods leave the settings made here alone.
pub fn turn_off_dwm_frame(hwnd: HWND) {
    set_attribute::<DWM_WINDOW_CORNER_PREFERENCE>(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND);
    set_attribute::<u32>(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
    set_attribute::<DWM_SYSTEMBACKDROP_TYPE>(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_NONE);
    turn_off_animations(hwnd);
    turn_off_accent_blur(hwnd);
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS::default());
    }
}

/// Stops DWM animating the window when it is shown or hidden.
/// Windows' "Animation effects" setting (Accessibility > Visual effects).
pub fn animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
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

pub fn turn_off_animations(hwnd: HWND) {
    set_attribute::<BOOL>(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &BOOL(1));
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

/// A rounded rectangle in physical pixels, relative to the window's client area.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RoundedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
}

/// The window exists only inside these shapes (a window region): clicks elsewhere go
/// to the windows behind it. A region has hard edges, and CreateRoundRectRgn's corners
/// are only roughly circular, so each shape is grown by `GROWTH` pixels to keep egui's
/// anti-aliased edge whole; what lies between is transparent.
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

/// Window styles the launcher never has: the caption (title bar and border), the system
/// menu and the minimize/maximize boxes, which DWM would draw over the content.
const FORBIDDEN_STYLES: u32 = WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
/// The launcher is always a popup window. winit makes an overlapped one, which Windows
/// treats as having a title bar whatever its other styles say.
const REQUIRED_STYLES: u32 = WS_POPUP.0;

/// Undocumented: asks DefWindowProc to draw the caption.
const WM_NCUAHDRAWCAPTION: u32 = 0x00AE;
/// Undocumented: asks DefWindowProc to draw the frame.
const WM_NCUAHDRAWFRAME: u32 = 0x00AF;

/// Frame (non-client) messages the window received, recorded by `frameless_filter` for
/// `take_frame_messages`.
#[derive(Clone, Copy)]
enum FrameMessage {
    FramePaint,
    CaptionDrawRequest,
    FrameDrawRequest,
    ActivationRepaint,
    HitTestOutsideClient,
    PointerOverFrame,
    TitleSet,
    IconSet,
}

impl FrameMessage {
    const ALL: [FrameMessage; 8] = [
        Self::FramePaint,
        Self::CaptionDrawRequest,
        Self::FrameDrawRequest,
        Self::ActivationRepaint,
        Self::HitTestOutsideClient,
        Self::PointerOverFrame,
        Self::TitleSet,
        Self::IconSet,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::FramePaint => "frame paint (not painted)",
            Self::CaptionDrawRequest => "caption draw request (not drawn)",
            Self::FrameDrawRequest => "frame draw request (not drawn)",
            Self::ActivationRepaint => "activation change (frame not repainted)",
            Self::HitTestOutsideClient => "hit test outside the content (answered content)",
            Self::PointerOverFrame => "pointer over the frame",
            Self::TitleSet => "title set",
            Self::IconSet => "icon set",
        }
    }

    fn bit(self) -> u32 {
        1 << self as u32
    }
}

static FRAME_MESSAGES_SEEN: AtomicU32 = AtomicU32::new(0);
static FRAME_MESSAGES_REPORTED: AtomicU32 = AtomicU32::new(0);
/// What Windows' own hit test last answered when it was not the content area.
static LAST_HIT_OUTSIDE_CLIENT: AtomicIsize = AtomicIsize::new(0);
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

fn note_frame_message(message: FrameMessage) {
    FRAME_MESSAGES_SEEN.fetch_or(message.bit(), Ordering::Relaxed);
}

/// The kinds of frame message received since the last call and not reported since
/// `report_frame_messages_again`, described, or `None` if there are none.
pub fn take_frame_messages() -> Option<String> {
    let received = FRAME_MESSAGES_SEEN.swap(0, Ordering::Relaxed);
    let seen = received & !FRAME_MESSAGES_REPORTED.fetch_or(received, Ordering::Relaxed);
    if seen == 0 {
        return None;
    }
    let names: Vec<String> = FrameMessage::ALL
        .iter()
        .filter(|m| seen & m.bit() != 0)
        .map(|m| match m {
            FrameMessage::HitTestOutsideClient => {
                format!("{}; Windows said {}", m.label(), hit_test_label(LAST_HIT_OUTSIDE_CLIENT.load(Ordering::Relaxed)))
            }
            _ => m.label().to_string(),
        })
        .collect();
    Some(names.join(", "))
}

/// Makes `take_frame_messages` report each kind again, once.
pub fn report_frame_messages_again() {
    FRAME_MESSAGES_REPORTED.store(0, Ordering::Relaxed);
}

fn hit_test_label(answer: isize) -> String {
    match answer {
        -2 => "error".into(),
        2 => "caption".into(),
        3 => "system menu".into(),
        8 => "minimize button".into(),
        9 => "maximize button".into(),
        10..=17 => "a window edge".into(),
        18 => "border".into(),
        20 => "close button".into(),
        other => format!("unnamed({other})"),
    }
}

/// Runs ahead of winit's window procedure and keeps the window frameless.
///
/// Filters every style change made to the window, including winit's own (it re-applies
/// its styles when the window is shown or resized): strips `FORBIDDEN_STYLES`, adds
/// `REQUIRED_STYLES`, and keeps it a tool window so it stays out of Alt+Tab and the taskbar. When `never_activate`
/// is 1, also keeps WS_EX_NOACTIVATE, so the window cannot take focus.
///
/// Answers WM_NCCALCSIZE with the whole window as client area. egui-winit asks winit
/// for the undecorated-window drop shadow, and winit makes room for it by moving the
/// client area a pixel down without shortening it, so its bottom row lay outside the
/// window and was never shown.
///
/// The window has no frame, so nothing reaches DefWindowProc's frame painting: frame
/// paints and caption or frame draw requests are dropped, activation changes pass on
/// without the repaint, and the hit test always answers the content area. Each is
/// recorded for `take_frame_messages`.
unsafe extern "system" fn frameless_filter(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    never_activate: usize,
) -> LRESULT {
    match message {
        // Leaving the proposed window rectangle as it is makes it the client rectangle.
        WM_NCCALCSIZE if wparam.0 != 0 => return LRESULT(0),
        WM_NCPAINT => {
            note_frame_message(FrameMessage::FramePaint);
            return LRESULT(0);
        }
        WM_NCUAHDRAWCAPTION => {
            note_frame_message(FrameMessage::CaptionDrawRequest);
            return LRESULT(0);
        }
        WM_NCUAHDRAWFRAME => {
            note_frame_message(FrameMessage::FrameDrawRequest);
            return LRESULT(0);
        }
        WM_NCACTIVATE => {
            note_frame_message(FrameMessage::ActivationRepaint);
            // An lparam of -1 tells DefWindowProc not to repaint the frame. winit reads
            // only wparam, so it still sees the activation change.
            return unsafe { DefSubclassProc(hwnd, message, wparam, LPARAM(-1)) };
        }
        WM_NCHITTEST => {
            let answer = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
            let content = [HTCLIENT as isize, HTNOWHERE as isize, HTTRANSPARENT as isize];
            if content.contains(&answer.0) {
                return answer;
            }
            LAST_HIT_OUTSIDE_CLIENT.store(answer.0, Ordering::Relaxed);
            note_frame_message(FrameMessage::HitTestOutsideClient);
            return LRESULT(HTCLIENT as isize);
        }
        // A system key without Alt held is F10, or any key while the window is in front
        // without keyboard focus. It goes on as a plain key, so DefWindowProc does not beep
        // for its character, and the window takes focus.
        WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCHAR if lparam.0 & ALT_HELD == 0 => {
            if take_keyboard_focus(hwnd) {
                KEY_WITHOUT_FOCUS.store(true, Ordering::Relaxed);
            }
            let plain = match message {
                WM_SYSKEYDOWN => WM_KEYDOWN,
                WM_SYSKEYUP => WM_KEYUP,
                _ => WM_CHAR,
            };
            return unsafe { DefSubclassProc(hwnd, plain, wparam, lparam) };
        }
        WM_NCMOUSEMOVE => note_frame_message(FrameMessage::PointerOverFrame),
        WM_SETTEXT => note_frame_message(FrameMessage::TitleSet),
        WM_SETICON => note_frame_message(FrameMessage::IconSet),
        _ => {}
    }
    if message == WM_STYLECHANGING {
        let change = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        let which = wparam.0 as i32;
        if which == GWL_STYLE.0 {
            change.styleNew = (change.styleNew & !FORBIDDEN_STYLES) | REQUIRED_STYLES;
        } else if which == GWL_EXSTYLE.0 {
            change.styleNew = (change.styleNew | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
            if never_activate == 1 {
                change.styleNew |= WS_EX_NOACTIVATE.0;
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

/// Installs `frameless_filter` and applies it to the window's current styles.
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

/// Centres the window horizontally on the monitor under the mouse cursor, near the top.
/// The window's top is `space_above` pixels higher, for content drawn above that line.
pub fn place_on_cursor_monitor(hwnd: HWND, space_above: i32) {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let work = info.rcWork;
        let mut window = RECT::default();
        let _ = GetWindowRect(hwnd, &mut window);
        let window_width = window.right - window.left;
        let x = work.left + ((work.right - work.left) - window_width) / 2;
        let y = (work.top + ((work.bottom - work.top) as f32 * TOP_OFFSET_FRACTION) as i32 - space_above).max(work.top);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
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
const BRIGHTNESS_CELL_PIXELS: i32 = 40;

/// Reads the screen behind the window from `from_top` pixels below its top edge,
/// `height` pixels down (cut off at the bottom of its monitor). The launcher must be
/// hidden, or it would read itself.
pub fn brightness_behind(hwnd: HWND, from_top: i32, height: i32) -> Option<BrightnessBehind> {
    let (left, window_top, width, _) = screen_rect(hwnd);
    let top = window_top + from_top;
    let monitor_bottom = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        info.rcMonitor.bottom
    };
    let height = height.min(monitor_bottom - top);
    if width <= 0 || height <= 0 {
        return None;
    }
    let pixels = read_screen(left, top, width, height)?;
    let brightness_at = |x: i32, y: i32| {
        let i = ((y * width + x) * 4) as usize;
        let (b, g, r) = (f32::from(pixels[i]), f32::from(pixels[i + 1]), f32::from(pixels[i + 2]));
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    const EVERY_NTH_PIXEL: i32 = 4;
    let mut result: Option<BrightnessBehind> = None;
    for cell_top in (0..height).step_by(BRIGHTNESS_CELL_PIXELS as usize) {
        for cell_left in (0..width).step_by(BRIGHTNESS_CELL_PIXELS as usize) {
            let (mut sum, mut count) = (0.0, 0.0);
            for y in (cell_top..(cell_top + BRIGHTNESS_CELL_PIXELS).min(height)).step_by(EVERY_NTH_PIXEL as usize) {
                for x in (cell_left..(cell_left + BRIGHTNESS_CELL_PIXELS).min(width)).step_by(EVERY_NTH_PIXEL as usize) {
                    sum += brightness_at(x, y);
                    count += 1.0;
                }
            }
            let mean = sum / count;
            result = Some(match result {
                None => BrightnessBehind { darkest: mean, brightest: mean },
                Some(r) => BrightnessBehind { darkest: r.darkest.min(mean), brightest: r.brightest.max(mean) },
            });
        }
    }
    result
}

/// The screen's pixels in a rectangle, as rows of blue, green, red, unused bytes.
fn read_screen(left: i32, top: i32, width: i32, height: i32) -> Option<Vec<u8>> {
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // rows from the top down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let mut pixels = None;
        if let Ok(bitmap) = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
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

/// Makes the window the foreground window and gives it keyboard focus.
///
/// Windows refuses SetForegroundWindow from a background process, with two
/// exceptions used here in turn: a thread attached to the foreground window's input
/// queue shares its permission, and any process may switch windows while Alt is held
/// (so that Alt+Tab works). The Alt release lands on this window, not the old one; but
/// when Windows refuses anyway, the window in front receives an Alt press and release,
/// which opens the menu bar in many programs, so `allow_alt` limits that to one try.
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
            let alt = |flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
            };
            SendInput(&[alt(KEYBD_EVENT_FLAGS(0))], std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
            SendInput(&[alt(KEYEVENTF_KEYUP)], std::mem::size_of::<INPUT>() as i32);
        }
        if GetForegroundWindow() == hwnd { FocusResult::TookWithAltHeld } else { FocusResult::Refused }
    }
}

/// The colour egui clears the window to, so the backdrop shows through.
pub fn transparent_clear_color() -> [f32; 4] {
    egui::Rgba::TRANSPARENT.to_array()
}
