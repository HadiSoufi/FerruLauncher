//! The launch-with shortcut, on one thread with its own message loop: a modifier tapped
//! on its own is caught by a low-level keyboard hook, and a combination is registered
//! with RegisterHotKey. Either raises `signal::request_toggle`. The same hook records a
//! new shortcut for the settings page (`start_recording`).
//!
//! How Start (Win) and the menu bar (Alt) are kept shut on a tap: Windows acts when it
//! sees the key go down and come back up with no other key in between. The hook swallows
//! the real release and injects an unassigned key (vkE8) followed by a fresh release, so
//! Windows sees a combination that does nothing.

use crate::{
    config::Hotkeys,
    dismiss, event_log,
    shortcut::{KeyDecision, Modifier, Modifiers, Recorder, RecordingOutcome, Shortcut},
    signal::{self, ToggleSource},
};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
            KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, SendInput,
            UnregisterHotKey, VIRTUAL_KEY, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RWIN,
        },
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT,
            LLKHF_INJECTED, MSG, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WM_APP,
            WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

/// A key unassigned by Windows; pressing it between a modifier's press and release
/// keeps Windows from acting on the release.
const UNASSIGNED_KEY: u16 = 0xE8;
/// Holding the key longer than this and releasing it is not a tap.
const LONGEST_TAP: Duration = Duration::from_millis(800);
const COMBINATION_HOTKEY_ID: i32 = 1;
/// Posted to the hotkey thread: re-read the shortcut and register it.
const RELOAD_SHORTCUT_MESSAGE: u32 = WM_APP + 1;
const START_RECORDING_MESSAGE: u32 = WM_APP + 2;
const STOP_RECORDING_MESSAGE: u32 = WM_APP + 3;

/// The modifier whose tap opens the launcher, as `encode_tap_key` numbers it.
static TAP_KEY: AtomicU8 = AtomicU8::new(NO_TAP_KEY);
const NO_TAP_KEY: u8 = 0;
/// The combination that opens the launcher, when the shortcut is one.
static COMBINATION: Mutex<Option<(Modifiers, u16)>> = Mutex::new(None);
/// Windows refused the combination: another program, or Windows itself, has it.
static REGISTRATION_FAILED: AtomicBool = AtomicBool::new(false);
static HOTKEY_THREAD_ID: AtomicU32 = AtomicU32::new(0);
/// How the last recording ended, until the settings page takes it.
static RECORDING_OUTCOME: Mutex<Option<RecordingOutcome>> = Mutex::new(None);

fn encode_tap_key(key: Option<Modifier>) -> u8 {
    match key {
        None => NO_TAP_KEY,
        Some(modifier) => 1 + Modifier::ALL.iter().position(|m| *m == modifier).unwrap_or(0) as u8,
    }
}

fn decode_tap_key(number: u8) -> Option<Modifier> {
    number.checked_sub(1).and_then(|index| Modifier::ALL.get(index as usize).copied())
}

fn is_windows_key(vk: u16) -> bool {
    vk == VK_LWIN.0 || vk == VK_RWIN.0
}

/// Decides whether a release of the tap key was a tap on its own.
pub struct TapDetector {
    key: Modifier,
    /// The key currently held (left or right), and since when.
    held: Option<(u16, Instant)>,
    other_key_pressed_while_held: bool,
}

impl TapDetector {
    pub fn new(key: Modifier) -> Self {
        Self { key, held: None, other_key_pressed_while_held: false }
    }

    fn is_tap_key(&self, vk: u16) -> bool {
        Modifier::of_key(vk) == Some(self.key)
    }

    pub fn on_key_down(&mut self, vk: u16, now: Instant) {
        if self.is_tap_key(vk) {
            // Key repeat sends more downs while held; only the first one starts a tap.
            if self.held.is_none() {
                self.held = Some((vk, now));
                self.other_key_pressed_while_held = false;
            }
        } else if self.held.is_some() {
            self.other_key_pressed_while_held = true;
        }
    }

    /// What releasing this key ends; None when it is not the tap key.
    pub fn on_key_up(&mut self, vk: u16, now: Instant) -> Option<TapKeyRelease> {
        if !self.is_tap_key(vk) {
            return None;
        }
        Some(match self.held.take() {
            Some((held_vk, since)) if held_vk == vk => {
                let held = now.duration_since(since);
                if self.other_key_pressed_while_held {
                    TapKeyRelease::WithAnotherKey
                } else if held > LONGEST_TAP {
                    TapKeyRelease::HeldTooLong { held }
                } else {
                    TapKeyRelease::Tap { held }
                }
            }
            _ => TapKeyRelease::WithoutItsPress,
        })
    }
}

/// How a press of the tap key ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapKeyRelease {
    Tap { held: Duration },
    HeldTooLong { held: Duration },
    /// Part of a shortcut such as Win+E.
    WithAnotherKey,
    /// The press was not seen, or was of the key on the other side.
    WithoutItsPress,
}

thread_local! {
    static DETECTOR: RefCell<Option<TapDetector>> = const { RefCell::new(None) };
    static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    static WINDOWS_KEY_HELD: Cell<bool> = const { Cell::new(false) };
}

fn key_input(vk: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

/// Sends the unassigned key's press and release, then the modifier's release.
fn release_without_effect(modifier_vk: u16) {
    let extended = [VK_LWIN.0, VK_RWIN.0, VK_RMENU.0, VK_RCONTROL.0].contains(&modifier_vk);
    let release = if extended { KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY } else { KEYEVENTF_KEYUP };
    let inputs = [
        key_input(UNASSIGNED_KEY, KEYBD_EVENT_FLAGS(0)),
        key_input(UNASSIGNED_KEY, KEYEVENTF_KEYUP),
        key_input(modifier_vk, release),
    ];
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
}

/// The recorder's decision on a key, while one is recording or finishing.
fn record_key(vk: u16, down: bool) -> Option<KeyDecision> {
    RECORDER.with(|slot| {
        let mut slot = slot.borrow_mut();
        let recorder = slot.as_mut()?;
        let had_outcome = recorder.outcome().is_some();
        let decision = if down { recorder.on_key_down(vk) } else { recorder.on_key_up(vk) };
        if let (false, Some(outcome)) = (had_outcome, recorder.outcome()) {
            match outcome {
                RecordingOutcome::Recorded(shortcut) => event_log::write(format_args!("recorded launch shortcut {shortcut}")),
                RecordingOutcome::Cancelled => event_log::write(format_args!("recording a launch shortcut cancelled with Esc")),
            }
            deliver_recording_outcome(outcome);
        }
        if recorder.finished() {
            *slot = None;
        }
        Some(decision)
    })
}

/// Watches for a tap of the tap key; Some when the event is swallowed.
fn watch_for_tap(vk: u16, down: bool) -> Option<LRESULT> {
    let key = decode_tap_key(TAP_KEY.load(Ordering::Relaxed))?;
    let now = Instant::now();
    DETECTOR.with(|slot| {
        let mut slot = slot.borrow_mut();
        let detector = match slot.as_mut() {
            Some(detector) if detector.key == key => detector,
            _ => slot.insert(TapDetector::new(key)),
        };
        if down {
            detector.on_key_down(vk, now);
            return None;
        }
        match detector.on_key_up(vk, now)? {
            TapKeyRelease::Tap { held } => {
                let kept_from_windows = key.acts_when_pressed_alone();
                if kept_from_windows {
                    release_without_effect(vk);
                }
                signal::request_toggle(ToggleSource::ShortcutTap);
                let kept = match key {
                    Modifier::Win => "; Start kept shut",
                    Modifier::Alt => "; menu bar kept shut",
                    _ => "",
                };
                event_log::write(format_args!("{} tapped ({} ms){kept}", key.name(), held.as_millis()));
                kept_from_windows.then_some(LRESULT(1))
            }
            release => {
                let how = match release {
                    TapKeyRelease::HeldTooLong { held } => format!("held {} ms, too long for a tap", held.as_millis()),
                    TapKeyRelease::WithAnotherKey => "part of a shortcut".to_string(),
                    _ => "without its press being seen".to_string(),
                };
                event_log::write(format_args!("{} released, {how}; passed on to Windows", key.name()));
                None
            }
        }
    })
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = info.flags.0 & LLKHF_INJECTED.0 != 0;
        let down = match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
            WM_KEYUP | WM_SYSKEYUP => Some(false),
            _ => None,
        };
        if let (false, Some(down)) = (injected, down) {
            let vk = info.vkCode as u16;
            if is_windows_key(vk) && down && !WINDOWS_KEY_HELD.replace(true) {
                let front = unsafe { GetForegroundWindow() };
                event_log::write(format_args!("Windows key down; {} in front", event_log::describe_window(front)));
            }
            if let Some(decision) = record_key(vk, down) {
                match decision {
                    KeyDecision::PassOn => {}
                    KeyDecision::Swallow => return LRESULT(1),
                    KeyDecision::ReleaseWithoutEffect => {
                        WINDOWS_KEY_HELD.set(false);
                        release_without_effect(vk);
                        return LRESULT(1);
                    }
                }
            } else if let Some(swallowed) = watch_for_tap(vk, down) {
                WINDOWS_KEY_HELD.set(false);
                return swallowed;
            }
            if is_windows_key(vk) && !down {
                WINDOWS_KEY_HELD.set(false);
                // `dismiss` ignores windows coming to the front while a Windows key is
                // down; see what is in front now that it is up.
                dismiss::recheck_front_window();
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Registers the combination in `COMBINATION`, replacing the one registered before.
fn register_combination(registered: &mut bool) {
    unsafe {
        if *registered {
            let _ = UnregisterHotKey(None, COMBINATION_HOTKEY_ID);
            *registered = false;
        }
    }
    let combination = *COMBINATION.lock().unwrap_or_else(|e| e.into_inner());
    let Some((modifiers, key)) = combination else {
        REGISTRATION_FAILED.store(false, Ordering::Relaxed);
        return;
    };
    let mut flags: HOT_KEY_MODIFIERS = MOD_NOREPEAT;
    for (held, flag) in [(modifiers.ctrl, MOD_CONTROL), (modifiers.alt, MOD_ALT), (modifiers.shift, MOD_SHIFT), (modifiers.win, MOD_WIN)] {
        if held {
            flags |= flag;
        }
    }
    *registered = unsafe { RegisterHotKey(None, COMBINATION_HOTKEY_ID, flags, u32::from(key)) }.is_ok();
    REGISTRATION_FAILED.store(!*registered, Ordering::Relaxed);
    let shortcut = Shortcut::Combination { modifiers, key };
    if *registered {
        event_log::write(format_args!("launch shortcut {shortcut} registered"));
    } else {
        event_log::write(format_args!("launch shortcut {shortcut} refused: Windows or another program has it"));
    }
}

fn store(hotkeys: &Hotkeys) {
    let (tap_key, combination) = match hotkeys.launch_with {
        Shortcut::Tap(modifier) => (Some(modifier), None),
        Shortcut::Combination { modifiers, key } => (None, Some((modifiers, key))),
    };
    TAP_KEY.store(encode_tap_key(tap_key), Ordering::Relaxed);
    *COMBINATION.lock().unwrap_or_else(|e| e.into_inner()) = combination;
}

/// Starts the hotkey thread.
pub fn spawn(hotkeys: &Hotkeys) {
    store(hotkeys);
    std::thread::Builder::new()
        .name("hotkeys".into())
        .spawn(|| unsafe {
            HOTKEY_THREAD_ID.store(windows::Win32::System::Threading::GetCurrentThreadId(), Ordering::SeqCst);
            let _hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), None, 0);
            let mut combination_registered = false;
            register_combination(&mut combination_registered);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                match msg.message {
                    WM_HOTKEY if msg.wParam.0 as i32 == COMBINATION_HOTKEY_ID => {
                        if RECORDER.with(|r| r.borrow().is_none()) {
                            signal::request_toggle(ToggleSource::ShortcutCombination);
                        }
                    }
                    RELOAD_SHORTCUT_MESSAGE => register_combination(&mut combination_registered),
                    START_RECORDING_MESSAGE => RECORDER.with(|r| *r.borrow_mut() = Some(Recorder::default())),
                    STOP_RECORDING_MESSAGE => RECORDER.with(|r| {
                        // A recorder that has its shortcut stays until it has released
                        // the keys it holds back.
                        let mut slot = r.borrow_mut();
                        if slot.as_ref().is_some_and(|recorder| recorder.outcome().is_none()) {
                            *slot = None;
                        }
                    }),
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        })
        .expect("spawn hotkey thread");
}

fn post_to_hotkey_thread(message: u32) {
    let thread_id = HOTKEY_THREAD_ID.load(Ordering::SeqCst);
    if thread_id != 0 {
        unsafe {
            let _ = PostThreadMessageW(thread_id, message, WPARAM(0), LPARAM(0));
        }
    }
}

/// Applies a changed shortcut to the running hotkey thread.
pub fn apply(hotkeys: &Hotkeys) {
    store(hotkeys);
    post_to_hotkey_thread(RELOAD_SHORTCUT_MESSAGE);
}

/// Whether the hotkey thread was started; it is not with `--no-hotkeys` or in test mode.
pub fn is_running() -> bool {
    HOTKEY_THREAD_ID.load(Ordering::SeqCst) != 0
}

/// Whether Windows refused the combination last registered.
pub fn registration_failed() -> bool {
    REGISTRATION_FAILED.load(Ordering::Relaxed)
}

/// Records the next shortcut pressed, instead of acting on any; `take_recording_outcome`
/// gives it.
pub fn start_recording() {
    *RECORDING_OUTCOME.lock().unwrap_or_else(|e| e.into_inner()) = None;
    post_to_hotkey_thread(START_RECORDING_MESSAGE);
}

pub fn stop_recording() {
    post_to_hotkey_thread(STOP_RECORDING_MESSAGE);
}

pub fn take_recording_outcome() -> Option<RecordingOutcome> {
    RECORDING_OUTCOME.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Hands a recording's outcome to the settings page, as the hook does; test mode,
/// which has no hook, calls it for its `record-shortcut` step.
pub fn deliver_recording_outcome(outcome: RecordingOutcome) {
    *RECORDING_OUTCOME.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    signal::wake_ui();
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LCONTROL, VK_LSHIFT};

    const KEY_A: u16 = 0x41;

    fn tap(release: Option<TapKeyRelease>) -> bool {
        matches!(release, Some(TapKeyRelease::Tap { .. }))
    }

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    fn win() -> TapDetector {
        TapDetector::new(Modifier::Win)
    }

    #[test]
    fn windows_key_alone_is_a_tap() {
        let mut d = win();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        assert!(tap(d.on_key_up(VK_LWIN.0, at(t, 120))));
    }

    #[test]
    fn windows_key_with_another_key_is_not_a_tap() {
        let mut d = win();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        d.on_key_down(KEY_A, at(t, 50));
        d.on_key_up(KEY_A, at(t, 80));
        assert!(!tap(d.on_key_up(VK_LWIN.0, at(t, 120))));
    }

    #[test]
    fn key_repeat_while_held_does_not_restart_the_tap() {
        let mut d = win();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        d.on_key_down(VK_LWIN.0, at(t, 500));
        d.on_key_down(VK_LWIN.0, at(t, 700));
        assert!(!tap(d.on_key_up(VK_LWIN.0, at(t, 900))), "held 900ms in total, longer than a tap");
    }

    #[test]
    fn long_hold_is_not_a_tap() {
        let mut d = win();
        let t = Instant::now();
        d.on_key_down(VK_RWIN.0, t);
        assert!(!tap(d.on_key_up(VK_RWIN.0, at(t, 1500))));
    }

    #[test]
    fn next_tap_after_a_combination_still_counts() {
        let mut d = win();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        d.on_key_down(KEY_A, at(t, 20));
        assert!(!tap(d.on_key_up(VK_LWIN.0, at(t, 60))));
        d.on_key_down(VK_LWIN.0, at(t, 300));
        assert!(tap(d.on_key_up(VK_LWIN.0, at(t, 380))));
    }

    #[test]
    fn a_release_says_why_it_was_not_a_tap() {
        let mut d = win();
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        assert_eq!(d.on_key_up(VK_LWIN.0, at(t, 900)), Some(TapKeyRelease::HeldTooLong { held: Duration::from_millis(900) }));
        d.on_key_down(VK_LWIN.0, at(t, 1000));
        d.on_key_down(KEY_A, at(t, 1020));
        assert_eq!(d.on_key_up(VK_LWIN.0, at(t, 1100)), Some(TapKeyRelease::WithAnotherKey));
        assert_eq!(d.on_key_up(KEY_A, at(t, 1120)), None);
    }

    #[test]
    fn release_without_press_is_not_a_tap() {
        let mut d = win();
        assert!(!tap(d.on_key_up(VK_LWIN.0, Instant::now())));
    }

    #[test]
    fn another_modifier_can_be_the_tap_key() {
        let mut d = TapDetector::new(Modifier::Ctrl);
        let t = Instant::now();
        d.on_key_down(VK_LWIN.0, t);
        assert_eq!(d.on_key_up(VK_LWIN.0, at(t, 50)), None, "Win is not the tap key");
        d.on_key_down(VK_LCONTROL.0, at(t, 100));
        assert!(tap(d.on_key_up(VK_LCONTROL.0, at(t, 180))));
        d.on_key_down(VK_LCONTROL.0, at(t, 300));
        d.on_key_down(VK_LSHIFT.0, at(t, 320));
        assert!(!tap(d.on_key_up(VK_LCONTROL.0, at(t, 380))), "Ctrl+Shift is not a Ctrl tap");
    }

    #[test]
    fn tap_keys_round_trip_through_their_numbers() {
        assert_eq!(decode_tap_key(encode_tap_key(None)), None);
        for modifier in Modifier::ALL {
            assert_eq!(decode_tap_key(encode_tap_key(Some(modifier))), Some(modifier));
        }
    }
}
