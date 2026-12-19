//! Hides the launcher on a click outside it (a low-level mouse hook) or when another
//! window comes to the front (a WinEvent hook), on a thread of its own with the hooks
//! installed only while the launcher is shown. Both raise `signal::request_hide`.

use crate::{
    event_log,
    window,
    signal::{self, HideReason, MessageThread},
    ui::FOCUS_ATTEMPT_WINDOW,
};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::SystemInformation::GetTickCount64,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GA_ROOT, GetAncestor, GetForegroundWindow,
            GetMessageW, HC_ACTION, HHOOK, KillTimer, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, SetTimer,
            SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP,
            WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_TIMER, WM_USER, WM_XBUTTONDOWN, WindowFromPoint,
        },
    },
};

const START_WATCHING_MESSAGE: u32 = WM_APP + 1;
const STOP_WATCHING_MESSAGE: u32 = WM_APP + 2;
const RECHECK_FRONT_WINDOW_MESSAGE: u32 = WM_APP + 3;

static WATCH_THREAD: MessageThread = MessageThread::new();
static LAUNCHER_WINDOW: AtomicIsize = AtomicIsize::new(0);
static GLASS_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// GetTickCount64 when watching started.
static SHOWN_AT_TICK: AtomicU64 = AtomicU64::new(0);
static LAUNCHER_HAS_BEEN_IN_FRONT: AtomicBool = AtomicBool::new(false);
/// Between `start_watching` and `stop_watching`.
static SHOWING: AtomicBool = AtomicBool::new(false);
/// GetTickCount64 when watching stopped.
static HIDDEN_AT_TICK: AtomicU64 = AtomicU64::new(0);
/// After showing and after hiding, the window in front is logged as it changes, for this
/// long. It is polled: Windows Search coming to the front raises no foreground event.
const FRONT_LOG_WINDOW_MS: u64 = 1000;
const FRONT_POLL_MS: u32 = 25;
/// While Start stays in front unasked, Escape is sent again this often.
const ESCAPE_REPEAT_MS: u64 = 100;

fn is_launcher_window(hwnd: HWND) -> bool {
    let value = hwnd.0 as isize;
    value != 0 && (value == LAUNCHER_WINDOW.load(Ordering::Relaxed) || value == GLASS_WINDOW.load(Ordering::Relaxed))
}

/// The top-level window a click at this screen point lands on, when it is not one of
/// the launcher's. Window regions count, so the clear space around the shapes is outside.
pub fn window_outside_launcher_at(point: POINT) -> Option<HWND> {
    let under = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
    (!is_launcher_window(under)).then_some(under)
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && matches!(wparam.0 as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
        let point = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt };
        if let Some(under) = window_outside_launcher_at(point) {
            signal::request_hide(HideReason::ClickedOutside { on: under.0 as isize });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn foreground_changed(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if SHOWING.load(Ordering::Relaxed) {
        front_window_changed(hwnd);
    }
}

/// What the launcher does about a window coming to the front.
#[derive(Debug, PartialEq, Eq)]
enum FrontResponse {
    Stay,
    Hide,
    /// Pressing Win brings an Explorer window to the front, and its release may be a tap.
    IgnoreWhileWindowsKeyDown,
}

/// Another window in front hides the launcher once the launcher has been in front, or
/// `FOCUS_ATTEMPT_WINDOW` after showing if it never got there.
fn respond_to_front(front: HWND, windows_key_down: bool) -> FrontResponse {
    if is_launcher_window(front) {
        LAUNCHER_HAS_BEEN_IN_FRONT.store(true, Ordering::Relaxed);
        return FrontResponse::Stay;
    }
    if front.0.is_null() {
        return FrontResponse::Stay;
    }
    if windows_key_down {
        return FrontResponse::IgnoreWhileWindowsKeyDown;
    }
    if is_start(front) && crate::hotkey::start_would_be_unasked() {
        return FrontResponse::Stay;
    }
    let shown_for_ms = unsafe { GetTickCount64() }.saturating_sub(SHOWN_AT_TICK.load(Ordering::Relaxed));
    if LAUNCHER_HAS_BEEN_IN_FRONT.load(Ordering::Relaxed) || shown_for_ms >= FOCUS_ATTEMPT_WINDOW.as_millis() as u64 {
        FrontResponse::Hide
    } else {
        FrontResponse::Stay
    }
}

fn front_window_changed(front: HWND) {
    match respond_to_front(front, window::windows_key_is_down()) {
        FrontResponse::Stay => {}
        FrontResponse::Hide => signal::request_hide(HideReason::OtherWindowInFront { window: front.0 as isize }),
        FrontResponse::IgnoreWhileWindowsKeyDown => event_log::write(format_args!(
            "not hiding: {} came to the front while a Windows key was down",
            event_log::describe_window(front)
        )),
    }
}

/// Tells `window_outside_launcher_at` which windows are the launcher's.
pub fn remember_windows(launcher: HWND, glass: Option<HWND>) {
    LAUNCHER_WINDOW.store(launcher.0 as isize, Ordering::Relaxed);
    GLASS_WINDOW.store(glass.map_or(0, |g| g.0 as isize), Ordering::Relaxed);
}

/// Starts the watch thread for these windows. Call once.
pub fn spawn(launcher: HWND, glass: Option<HWND>) {
    remember_windows(launcher, glass);
    std::thread::Builder::new()
        .name("dismiss".into())
        .spawn(|| unsafe {
            let mut msg = MSG::default();
            // Creates this thread's message queue, so posts to it succeed from now on.
            let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
            WATCH_THREAD.register_current();
            let mut mouse: Option<HHOOK> = None;
            let mut foreground: Option<HWINEVENTHOOK> = None;
            let mut front_poll: Option<usize> = None;
            let mut last_front = HWND::default();
            let mut escape_sent_at: u64 = 0;
            let start_front_poll = |poll: &mut Option<usize>, last: &mut HWND| {
                if let Some(timer) = poll.take() {
                    let _ = KillTimer(None, timer);
                }
                *last = GetForegroundWindow();
                let timer = SetTimer(None, 0, FRONT_POLL_MS, None);
                *poll = (timer != 0).then_some(timer);
            };
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                match msg.message {
                    START_WATCHING_MESSAGE => {
                        if mouse.is_none() {
                            mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0).ok();
                        }
                        if foreground.is_none() {
                            let hook = SetWinEventHook(
                                EVENT_SYSTEM_FOREGROUND,
                                EVENT_SYSTEM_FOREGROUND,
                                None,
                                Some(foreground_changed),
                                0,
                                0,
                                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                            );
                            foreground = (!hook.is_invalid()).then_some(hook);
                        }
                        // The launcher may have come to the front before the hook existed.
                        if is_launcher_window(GetForegroundWindow()) {
                            LAUNCHER_HAS_BEEN_IN_FRONT.store(true, Ordering::Relaxed);
                        }
                        start_front_poll(&mut front_poll, &mut last_front);
                    }
                    RECHECK_FRONT_WINDOW_MESSAGE => {
                        if foreground.is_some() && SHOWING.load(Ordering::Relaxed) {
                            front_window_changed(GetForegroundWindow());
                        }
                    }
                    STOP_WATCHING_MESSAGE => {
                        if let Some(hook) = mouse.take() {
                            let _ = UnhookWindowsHookEx(hook);
                        }
                        if let Some(hook) = foreground.take() {
                            let _ = UnhookWinEvent(hook);
                        }
                        start_front_poll(&mut front_poll, &mut last_front);
                    }
                    WM_TIMER => {
                        let (since, after) = if SHOWING.load(Ordering::Relaxed) {
                            (SHOWN_AT_TICK.load(Ordering::Relaxed), "showing")
                        } else {
                            (HIDDEN_AT_TICK.load(Ordering::Relaxed), "hiding")
                        };
                        let elapsed = GetTickCount64().saturating_sub(since);
                        if elapsed > FRONT_LOG_WINDOW_MS {
                            let _ = KillTimer(None, msg.wParam.0);
                            front_poll = None;
                        } else {
                            let front = GetForegroundWindow();
                            let start_unasked = is_start(front) && crate::hotkey::start_would_be_unasked();
                            if front != last_front {
                                event_log::write(format_args!(
                                    "after {after}: {} in front, {elapsed} ms later",
                                    event_log::describe_window(front)
                                ));
                                last_front = front;
                                if start_unasked {
                                    event_log::write("Start opened by itself after a Win tap; closing it with Escape");
                                    escape_sent_at = 0;
                                }
                            }
                            let now = GetTickCount64();
                            if start_unasked && now.saturating_sub(escape_sent_at) >= ESCAPE_REPEAT_MS {
                                close_start();
                                escape_sent_at = now;
                                if SHOWING.load(Ordering::Relaxed) {
                                    signal::request_focus();
                                }
                            }
                        }
                    }
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        })
        .expect("spawn dismiss thread");
}

/// Call when the launcher is shown.
pub fn start_watching() {
    SHOWN_AT_TICK.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
    LAUNCHER_HAS_BEEN_IN_FRONT.store(false, Ordering::Relaxed);
    SHOWING.store(true, Ordering::Relaxed);
    WATCH_THREAD.post(START_WATCHING_MESSAGE);
}

/// Call when the launcher is hidden.
pub fn stop_watching() {
    HIDDEN_AT_TICK.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
    SHOWING.store(false, Ordering::Relaxed);
    WATCH_THREAD.post(STOP_WATCHING_MESSAGE);
}

/// Applies the foreground rule to the window in front now; for when a Windows key is
/// released without being a tap.
pub fn recheck_front_window() {
    WATCH_THREAD.post(RECHECK_FRONT_WINDOW_MESSAGE);
}

/// Start has keyboard focus while it is in front, so an Escape sent now reaches it. One
/// sent the moment Start comes to the front can arrive before Start takes keys.
fn close_start() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_ESCAPE};
    crate::hotkey::send_keys([(VK_ESCAPE.0, KEYBD_EVENT_FLAGS(0)), (VK_ESCAPE.0, KEYEVENTF_KEYUP)]);
}

/// Start, or Search, which hosts Start on newer Windows 11.
fn is_start(hwnd: HWND) -> bool {
    matches!(event_log::program_of(hwnd).as_str(), "SearchHost.exe" | "StartMenuExperienceHost.exe")
}

/// Milliseconds since the launcher was shown, while it is shown.
pub fn ms_since_shown() -> Option<u64> {
    SHOWING
        .load(Ordering::Relaxed)
        .then(|| unsafe { GetTickCount64() }.saturating_sub(SHOWN_AT_TICK.load(Ordering::Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The rule reads and writes this module's statics, so its tests take turns.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    const LAUNCHER: isize = 0x1000;
    const OTHER_WINDOW: isize = 0x2000;

    fn shown(ms_ago: u64, launcher_has_been_in_front: bool) -> std::sync::MutexGuard<'static, ()> {
        let turn = signal::lock(&ONE_AT_A_TIME);
        remember_windows(HWND(LAUNCHER as *mut _), None);
        SHOWN_AT_TICK.store(unsafe { GetTickCount64() } - ms_ago, Ordering::Relaxed);
        LAUNCHER_HAS_BEEN_IN_FRONT.store(launcher_has_been_in_front, Ordering::Relaxed);
        turn
    }

    fn window(raw: isize) -> HWND {
        HWND(raw as *mut _)
    }

    #[test]
    fn launcher_coming_to_the_front_is_noted_and_does_not_hide() {
        let _turn = shown(10, false);
        assert_eq!(respond_to_front(window(LAUNCHER), false), FrontResponse::Stay);
        assert!(LAUNCHER_HAS_BEEN_IN_FRONT.load(Ordering::Relaxed));
    }

    #[test]
    fn another_window_after_the_launcher_was_in_front_hides() {
        let _turn = shown(10, true);
        assert_eq!(respond_to_front(window(OTHER_WINDOW), false), FrontResponse::Hide);
    }

    #[test]
    fn another_window_while_still_asking_for_focus_does_not_hide() {
        let _turn = shown(100, false);
        assert_eq!(respond_to_front(window(OTHER_WINDOW), false), FrontResponse::Stay);
    }

    #[test]
    fn another_window_after_focus_was_never_given_hides() {
        let _turn = shown(FOCUS_ATTEMPT_WINDOW.as_millis() as u64 + 100, false);
        assert_eq!(respond_to_front(window(OTHER_WINDOW), false), FrontResponse::Hide);
    }

    #[test]
    fn another_window_while_a_windows_key_is_down_does_not_hide() {
        let _turn = shown(10_000, true);
        assert_eq!(respond_to_front(window(OTHER_WINDOW), true), FrontResponse::IgnoreWhileWindowsKeyDown);
    }

    #[test]
    fn no_window_in_front_does_not_hide() {
        let _turn = shown(10_000, true);
        assert_eq!(respond_to_front(window(0), false), FrontResponse::Stay);
    }
}
