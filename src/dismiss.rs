//! Hides the launcher when the user clicks outside it or another window comes to the
//! front, whether or not the launcher ever got focus. The hooks live on their own thread
//! with its own message loop, and are installed only while the launcher is shown:
//!
//! - a low-level mouse hook: a button press on a point where neither of the launcher's
//!   windows is (window regions count, so the clear space around the shapes is outside)
//!   is a click outside;
//! - a WinEvent hook on foreground changes: another window coming to the front once the
//!   launcher has been in front, or, if it never got there, once `FOCUS_ATTEMPT_WINDOW`
//!   has passed since showing (until then the launcher is still asking for focus).
//!   Changes while a Windows key is held are ignored: pressing Win brings an Explorer
//!   window to the front, and the release may be a tap that the hotkey hook handles.
//!   When the release is not a tap, the hotkey hook asks for the front window to be
//!   checked again (`recheck_front_window`).
//!
//! Both raise `signal::request_hide`; the UI decides whether to act on it.
//!
//! For `AFTER_HIDING_LOG_WINDOW_MS` after the launcher hides, the window in front is read
//! every `AFTER_HIDING_POLL_MS` and each change is logged (Windows Search opening after a
//! Win tap, say). It is polled because Search coming to the front raises no foreground
//! event.

use crate::{
    signal::{self, HideReason},
    ui::FOCUS_ATTEMPT_WINDOW,
};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{SystemInformation::GetTickCount64, Threading::GetCurrentThreadId},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LWIN, VK_RWIN},
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GA_ROOT, GetAncestor, GetForegroundWindow,
            GetMessageW, HC_ACTION, HHOOK, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, KillTimer, PeekMessageW, PostThreadMessageW, SetTimer, WM_TIMER,
            SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_USER,
            WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_XBUTTONDOWN, WindowFromPoint,
        },
    },
};

const START_WATCHING_MESSAGE: u32 = WM_APP + 1;
const STOP_WATCHING_MESSAGE: u32 = WM_APP + 2;
const RECHECK_FRONT_WINDOW_MESSAGE: u32 = WM_APP + 3;

static WATCH_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static LAUNCHER_WINDOW: AtomicIsize = AtomicIsize::new(0);
static GLASS_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// GetTickCount64 when watching started.
static SHOWN_AT_TICK: AtomicU64 = AtomicU64::new(0);
static LAUNCHER_HAS_BEEN_IN_FRONT: AtomicBool = AtomicBool::new(false);
/// Between `start_watching` and `stop_watching`.
static SHOWING: AtomicBool = AtomicBool::new(false);
/// GetTickCount64 when watching stopped.
static HIDDEN_AT_TICK: AtomicU64 = AtomicU64::new(0);
const AFTER_HIDING_LOG_WINDOW_MS: u64 = 1000;
const AFTER_HIDING_POLL_MS: u32 = 25;

fn is_launchers(hwnd: HWND) -> bool {
    let value = hwnd.0 as isize;
    value != 0 && (value == LAUNCHER_WINDOW.load(Ordering::Relaxed) || value == GLASS_WINDOW.load(Ordering::Relaxed))
}

/// The top-level window a click at this screen point lands on, when it is not one of
/// the launcher's. Window regions count, so the clear space around the shapes is outside.
pub fn window_outside_launcher_at(point: POINT) -> Option<HWND> {
    let under = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
    (!is_launchers(under)).then_some(under)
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
        note_foreground(hwnd, windows_key_is_down());
    }
}

fn windows_key_is_down() -> bool {
    // The high bit (a negative value) means the key is down now.
    unsafe { GetAsyncKeyState(VK_LWIN.0 as i32) < 0 || GetAsyncKeyState(VK_RWIN.0 as i32) < 0 }
}

fn note_foreground(front: HWND, windows_key_down: bool) {
    if is_launchers(front) {
        LAUNCHER_HAS_BEEN_IN_FRONT.store(true, Ordering::Relaxed);
        return;
    }
    if front.0.is_null() {
        return;
    }
    if windows_key_down {
        #[cfg(not(test))]
        crate::event_log::write(format_args!(
            "not hiding: {} came to the front while a Windows key was down",
            crate::event_log::describe_window(front)
        ));
        return;
    }
    let shown_for_ms = unsafe { GetTickCount64() }.saturating_sub(SHOWN_AT_TICK.load(Ordering::Relaxed));
    if LAUNCHER_HAS_BEEN_IN_FRONT.load(Ordering::Relaxed) || shown_for_ms >= FOCUS_ATTEMPT_WINDOW.as_millis() as u64 {
        signal::request_hide(HideReason::OtherWindowInFront { window: front.0 as isize });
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
            WATCH_THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
            let mut mouse: Option<HHOOK> = None;
            let mut foreground: Option<HWINEVENTHOOK> = None;
            let mut after_hiding_poll: Option<usize> = None;
            let mut front_after_hiding = HWND::default();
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
                        if is_launchers(GetForegroundWindow()) {
                            LAUNCHER_HAS_BEEN_IN_FRONT.store(true, Ordering::Relaxed);
                        }
                    }
                    RECHECK_FRONT_WINDOW_MESSAGE => {
                        if foreground.is_some() && SHOWING.load(Ordering::Relaxed) {
                            note_foreground(GetForegroundWindow(), windows_key_is_down());
                        }
                    }
                    STOP_WATCHING_MESSAGE => {
                        if let Some(hook) = mouse.take() {
                            let _ = UnhookWindowsHookEx(hook);
                        }
                        if let Some(hook) = foreground.take() {
                            let _ = UnhookWinEvent(hook);
                        }
                        if let Some(timer) = after_hiding_poll.take() {
                            let _ = KillTimer(None, timer);
                        }
                        front_after_hiding = GetForegroundWindow();
                        let timer = SetTimer(None, 0, AFTER_HIDING_POLL_MS, None);
                        after_hiding_poll = (timer != 0).then_some(timer);
                    }
                    WM_TIMER => {
                        let since_hiding = GetTickCount64().saturating_sub(HIDDEN_AT_TICK.load(Ordering::Relaxed));
                        if SHOWING.load(Ordering::Relaxed) || since_hiding > AFTER_HIDING_LOG_WINDOW_MS {
                            let _ = KillTimer(None, msg.wParam.0);
                            after_hiding_poll = None;
                        } else {
                            let front = GetForegroundWindow();
                            if front != front_after_hiding {
                                crate::event_log::write(format_args!(
                                    "after hiding: {} in front, {since_hiding} ms later",
                                    crate::event_log::describe_window(front)
                                ));
                                front_after_hiding = front;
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
    post(START_WATCHING_MESSAGE);
}

/// Call when the launcher is hidden.
pub fn stop_watching() {
    HIDDEN_AT_TICK.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
    SHOWING.store(false, Ordering::Relaxed);
    post(STOP_WATCHING_MESSAGE);
}

/// Applies the foreground rule to the window in front now; for when a Windows key is
/// released without being a tap.
pub fn recheck_front_window() {
    post(RECHECK_FRONT_WINDOW_MESSAGE);
}

fn post(message: u32) {
    let thread = WATCH_THREAD_ID.load(Ordering::SeqCst);
    if thread != 0 {
        unsafe {
            let _ = PostThreadMessageW(thread, message, WPARAM(0), LPARAM(0));
        }
    }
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
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        remember_windows(HWND(LAUNCHER as *mut _), None);
        SHOWN_AT_TICK.store(unsafe { GetTickCount64() } - ms_ago, Ordering::Relaxed);
        LAUNCHER_HAS_BEEN_IN_FRONT.store(launcher_has_been_in_front, Ordering::Relaxed);
        let _ = signal::take_hide_request();
        turn
    }

    fn window(raw: isize) -> HWND {
        HWND(raw as *mut _)
    }

    #[test]
    fn launcher_coming_to_the_front_is_noted_and_does_not_hide() {
        let _turn = shown(10, false);
        note_foreground(window(LAUNCHER), false);
        assert!(LAUNCHER_HAS_BEEN_IN_FRONT.load(Ordering::Relaxed));
        assert_eq!(signal::take_hide_request(), None);
    }

    #[test]
    fn another_window_after_the_launcher_was_in_front_hides() {
        let _turn = shown(10, true);
        note_foreground(window(OTHER_WINDOW), false);
        assert_eq!(signal::take_hide_request(), Some(HideReason::OtherWindowInFront { window: OTHER_WINDOW }));
    }

    #[test]
    fn another_window_while_still_asking_for_focus_does_not_hide() {
        let _turn = shown(100, false);
        note_foreground(window(OTHER_WINDOW), false);
        assert_eq!(signal::take_hide_request(), None);
    }

    #[test]
    fn another_window_after_focus_was_never_given_hides() {
        let _turn = shown(FOCUS_ATTEMPT_WINDOW.as_millis() as u64 + 100, false);
        note_foreground(window(OTHER_WINDOW), false);
        assert_eq!(signal::take_hide_request(), Some(HideReason::OtherWindowInFront { window: OTHER_WINDOW }));
    }

    #[test]
    fn another_window_while_a_windows_key_is_down_does_not_hide() {
        let _turn = shown(10_000, true);
        note_foreground(window(OTHER_WINDOW), true);
        assert_eq!(signal::take_hide_request(), None);
    }

    #[test]
    fn no_window_in_front_does_not_hide() {
        let _turn = shown(10_000, true);
        note_foreground(window(0), false);
        assert_eq!(signal::take_hide_request(), None);
    }
}
