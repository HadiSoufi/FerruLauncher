//! Global hotkeys: a tap of the Windows key on its own (low-level keyboard hook),
//! and optionally Alt+Space (RegisterHotKey). Both run on one thread with its own
//! message loop and raise `signal::request_toggle`.
//!
//! How the Start menu is kept shut: Windows opens Start when it sees Win go down and
//! come back up with no other key in between. When the hook sees exactly that, it
//! swallows the real Win-up and injects an unassigned key (vkE8) followed by a fresh
//! Win-up, so Windows sees Win+vkE8 — a combination that does nothing.

use crate::{
    config::Hotkeys,
    dismiss, event_log,
    signal::{self, ToggleSource},
};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
            KEYEVENTF_KEYUP, MOD_ALT, MOD_NOREPEAT, RegisterHotKey, SendInput, UnregisterHotKey,
            VIRTUAL_KEY, VK_LWIN, VK_RWIN, VK_SPACE,
        },
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT,
            LLKHF_INJECTED, MSG, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
            WH_KEYBOARD_LL, WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

/// A key unassigned by Windows; pressing it between Win-down and Win-up stops Start.
const START_MENU_MASK_KEY: u16 = 0xE8;
/// Holding Win longer than this and releasing it is not a tap.
const LONGEST_TAP: Duration = Duration::from_millis(800);
const ALT_SPACE_HOTKEY_ID: i32 = 1;
/// Posted to the hotkey thread to re-read the enabled hotkeys.
const RELOAD_HOTKEYS_MESSAGE: u32 = WM_APP + 1;

static TAP_WINDOWS_KEY_ENABLED: AtomicBool = AtomicBool::new(true);
static ALT_SPACE_ENABLED: AtomicBool = AtomicBool::new(false);
static HOTKEY_THREAD_ID: AtomicU32 = AtomicU32::new(0);

fn is_windows_key(vk: u16) -> bool {
    vk == VK_LWIN.0 || vk == VK_RWIN.0
}

/// Decides whether a Windows key release was a tap on its own.
#[derive(Default)]
pub struct WinTapDetector {
    /// The Windows key currently held, and since when.
    held_windows_key: Option<(u16, Instant)>,
    other_key_pressed_while_held: bool,
}

impl WinTapDetector {
    pub fn on_key_down(&mut self, vk: u16, now: Instant) {
        if is_windows_key(vk) {
            // Key repeat sends more downs while held; only the first one starts a tap.
            if self.held_windows_key.is_none() {
                self.held_windows_key = Some((vk, now));
                self.other_key_pressed_while_held = false;
            }
        } else if self.held_windows_key.is_some() {
            self.other_key_pressed_while_held = true;
        }
    }

    /// What releasing this key ends; None when it is not a Windows key.
    pub fn on_key_up(&mut self, vk: u16, now: Instant) -> Option<WindowsKeyRelease> {
        if !is_windows_key(vk) {
            return None;
        }
        Some(match self.held_windows_key.take() {
            Some((held_vk, since)) if held_vk == vk => {
                let held = now.duration_since(since);
                if self.other_key_pressed_while_held {
                    WindowsKeyRelease::WithAnotherKey
                } else if held > LONGEST_TAP {
                    WindowsKeyRelease::HeldTooLong { held }
                } else {
                    WindowsKeyRelease::Tap { held }
                }
            }
            _ => WindowsKeyRelease::WithoutItsPress,
        })
    }
}

/// How a press of the Windows key ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowsKeyRelease {
    Tap { held: Duration },
    HeldTooLong { held: Duration },
    /// Part of a shortcut such as Win+E.
    WithAnotherKey,
    /// The press was not seen, or was of the other Windows key.
    WithoutItsPress,
}


thread_local! {
    static DETECTOR: RefCell<WinTapDetector> = RefCell::new(WinTapDetector::default());
}

fn key_input(vk: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

/// Sends mask-key down, mask-key up, then the Windows key's release.
fn release_windows_key_without_start(windows_vk: u16) {
    let inputs = [
        key_input(START_MENU_MASK_KEY, KEYBD_EVENT_FLAGS(0)),
        key_input(START_MENU_MASK_KEY, KEYEVENTF_KEYUP),
        key_input(windows_vk, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY),
    ];
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && TAP_WINDOWS_KEY_ENABLED.load(Ordering::Relaxed) {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = info.flags.0 & LLKHF_INJECTED.0 != 0;
        if !injected {
            let vk = info.vkCode as u16;
            let now = Instant::now();
            match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    let press_starts = is_windows_key(vk) && DETECTOR.with(|d| d.borrow().held_windows_key.is_none());
                    DETECTOR.with(|d| d.borrow_mut().on_key_down(vk, now));
                    if press_starts {
                        let front = unsafe { GetForegroundWindow() };
                        event_log::write(format_args!("Windows key down; {} in front", event_log::describe_window(front)));
                    }
                }
                WM_KEYUP | WM_SYSKEYUP => match DETECTOR.with(|d| d.borrow_mut().on_key_up(vk, now)) {
                    Some(WindowsKeyRelease::Tap { held }) => {
                        release_windows_key_without_start(vk);
                        signal::request_toggle(ToggleSource::WindowsKeyTap);
                        event_log::write(format_args!("Windows key tapped ({} ms); Start kept shut", held.as_millis()));
                        return LRESULT(1);
                    }
                    Some(release) => {
                        let how = match release {
                            WindowsKeyRelease::HeldTooLong { held } => format!("held {} ms, too long for a tap", held.as_millis()),
                            WindowsKeyRelease::WithAnotherKey => "part of a shortcut".to_string(),
                            _ => "without its press being seen".to_string(),
                        };
                        event_log::write(format_args!("Windows key released, {how}; passed on to Windows"));
                        dismiss::recheck_front_window();
                    }
                    None => {}
                },
                _ => {}
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn sync_alt_space_registration(registered: &mut bool) {
    let wanted = ALT_SPACE_ENABLED.load(Ordering::Relaxed);
    unsafe {
        if wanted && !*registered {
            *registered =
                RegisterHotKey(None, ALT_SPACE_HOTKEY_ID, MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32)
                    .is_ok();
        } else if !wanted && *registered {
            let _ = UnregisterHotKey(None, ALT_SPACE_HOTKEY_ID);
            *registered = false;
        }
    }
}

/// Starts the hotkey thread.
pub fn spawn(hotkeys: &Hotkeys) {
    TAP_WINDOWS_KEY_ENABLED.store(hotkeys.tap_windows_key, Ordering::Relaxed);
    ALT_SPACE_ENABLED.store(hotkeys.alt_space, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("hotkeys".into())
        .spawn(|| unsafe {
            HOTKEY_THREAD_ID.store(windows::Win32::System::Threading::GetCurrentThreadId(), Ordering::SeqCst);
            let _hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), None, 0);
            let mut alt_space_registered = false;
            sync_alt_space_registration(&mut alt_space_registered);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                match msg.message {
                    WM_HOTKEY if msg.wParam.0 as i32 == ALT_SPACE_HOTKEY_ID => signal::request_toggle(ToggleSource::AltSpace),
                    RELOAD_HOTKEYS_MESSAGE => sync_alt_space_registration(&mut alt_space_registered),
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        })
        .expect("spawn hotkey thread");
}

/// Applies changed hotkey settings to the running hotkey thread.
pub fn apply(hotkeys: &Hotkeys) {
    TAP_WINDOWS_KEY_ENABLED.store(hotkeys.tap_windows_key, Ordering::Relaxed);
    ALT_SPACE_ENABLED.store(hotkeys.alt_space, Ordering::Relaxed);
    let thread_id = HOTKEY_THREAD_ID.load(Ordering::SeqCst);
    if thread_id != 0 {
        unsafe {
            let _ = PostThreadMessageW(thread_id, RELOAD_HOTKEYS_MESSAGE, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: u16 = 0x41;

    fn tap(release: Option<WindowsKeyRelease>) -> bool {
        matches!(release, Some(WindowsKeyRelease::Tap { .. }))
    }

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn windows_key_alone_is_a_tap() {
        let mut d = WinTapDetector::default();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        assert!(tap(d.on_key_up(VK_LWIN.0, at(t, 120))));
    }

    #[test]
    fn windows_key_with_another_key_is_not_a_tap() {
        let mut d = WinTapDetector::default();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        d.on_key_down(KEY_A, at(t, 50));
        d.on_key_up(KEY_A, at(t, 80));
        assert!(!tap(d.on_key_up(VK_LWIN.0, at(t, 120))));
    }

    #[test]
    fn key_repeat_while_held_does_not_restart_the_tap() {
        let mut d = WinTapDetector::default();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        d.on_key_down(VK_LWIN.0, at(t, 500));
        d.on_key_down(VK_LWIN.0, at(t, 700));
        assert!(!tap(d.on_key_up(VK_LWIN.0, at(t, 900))), "held 900ms in total, longer than a tap");
    }

    #[test]
    fn long_hold_is_not_a_tap() {
        let mut d = WinTapDetector::default();
        let t = Instant::now();
        d.on_key_down(VK_RWIN.0, t);
        assert!(!tap(d.on_key_up(VK_RWIN.0, at(t, 1500))));
    }

    #[test]
    fn next_tap_after_a_combination_still_counts() {
        let mut d = WinTapDetector::default();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        d.on_key_down(KEY_A, at(t, 20));
        assert!(!tap(d.on_key_up(VK_LWIN.0, at(t, 60))));
        d.on_key_down(VK_LWIN.0, at(t, 300));
        assert!(tap(d.on_key_up(VK_LWIN.0, at(t, 380))));
    }

    #[test]
    fn a_release_says_why_it_was_not_a_tap() {
        let mut d = WinTapDetector::default();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        assert_eq!(d.on_key_up(VK_LWIN.0, at(t, 900)), Some(WindowsKeyRelease::HeldTooLong { held: Duration::from_millis(900) }));
        d.on_key_down(VK_LWIN.0, at(t, 1000));
        d.on_key_down(KEY_A, at(t, 1020));
        assert_eq!(d.on_key_up(VK_LWIN.0, at(t, 1100)), Some(WindowsKeyRelease::WithAnotherKey));
        assert_eq!(d.on_key_up(KEY_A, at(t, 1120)), None);
    }

    #[test]
    fn release_without_press_is_not_a_tap() {
        let mut d = WinTapDetector::default();
        assert!(!tap(d.on_key_up(VK_LWIN.0, Instant::now())));
    }
}
