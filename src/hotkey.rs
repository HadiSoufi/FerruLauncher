//! The launch-with shortcut, on one thread with its own message loop: a modifier tapped
//! on its own is caught by a low-level keyboard hook, and a combination is registered
//! with RegisterHotKey. Either raises `signal::request_toggle`. The same hook records a
//! new shortcut for the settings page (`start_recording`).

use crate::{
    config::Hotkeys,
    dismiss, event_log,
    shortcut::{self, KeyDecision, Modifier, Recorder, RecordingOutcome, Shortcut, TapDetector, TapKeyRelease},
    signal::{self, Mailbox, MessageThread, ToggleSource, lock},
};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{
        Shutdown::LockWorkStation,
        SystemInformation::{GetTickCount, GetTickCount64},
        Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST},
    },
    UI::{
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
            MOD_NOREPEAT, RegisterHotKey, SendInput, UnregisterHotKey, VIRTUAL_KEY, VK_LWIN, VK_RCONTROL, VK_RMENU,
            VK_RWIN,
        },
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
            LLKHF_EXTENDED, LLKHF_INJECTED, MSG, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
            WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
        },
    },
};

/// Windows acts on Win or Alt (Start, the menu bar) when it sees the key go down and up
/// with no other key between, so their release is preceded by this unassigned key.
const UNASSIGNED_KEY: u16 = 0xE8;
const COMBINATION_HOTKEY_ID: i32 = 1;
/// Posted to the hotkey thread: register the combination in `SHORTCUT`.
const RELOAD_SHORTCUT_MESSAGE: u32 = WM_APP + 1;
const START_RECORDING_MESSAGE: u32 = WM_APP + 2;
const STOP_RECORDING_MESSAGE: u32 = WM_APP + 3;
/// Posted by the hook to its own thread, which raises the toggle once the hook has
/// answered: raising it wakes egui, which can wait on a lock the UI thread holds.
const TAP_TOGGLE_MESSAGE: u32 = WM_APP + 4;
/// A hook call that took this long may have run past Windows' limit, after which Windows
/// passes the key on whatever the hook answers.
const SLOW_HOOK_MS: u128 = 20;
/// How often the keyboard hook is put back. Windows removes a low-level hook, without
/// telling it, when a call to it does not return in time (LowLevelHooksTimeout), which
/// heavy load alone can cause.
const HOOK_REINSTALL_MS: u32 = 2000;
/// A Windows key event the hook reaches this long after it happened is logged.
const LATE_HOOK_MS: u32 = 30;

static SHORTCUT: Mutex<Option<Shortcut>> = Mutex::new(None);
static KEEP_START_CLOSED: AtomicBool = AtomicBool::new(false);
/// A Windows key is physically down, as the hook saw it. GetAsyncKeyState misses a press
/// the hook swallowed.
static WINDOWS_KEY_HELD: AtomicBool = AtomicBool::new(false);
/// GetTickCount64 when a held-back Win was last passed on to Windows with another key.
static PASSED_ON_AT_TICK: AtomicU64 = AtomicU64::new(0);
/// GetTickCount64 when a held-back Win was last tapped.
static HELD_BACK_TAP_AT_TICK: AtomicU64 = AtomicU64::new(0);
/// Start coming to the front this long after a held-back Win tap, with no Win shortcut
/// passed on to Windows meanwhile, was not asked for. It has come 125 to 650 ms after one.
const UNASKED_START_MS: u64 = 1500;
/// Windows refused the combination: another program, or Windows itself, has it.
static REGISTRATION_FAILED: AtomicBool = AtomicBool::new(false);
static HOTKEY_THREAD: MessageThread = MessageThread::new();
static RECORDING_OUTCOME: Mailbox<RecordingOutcome> = Mailbox::new();

thread_local! {
    static DETECTOR: RefCell<Option<TapDetector>> = const { RefCell::new(None) };
    static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    static WIN_PRESS: Cell<WinPress> = const { Cell::new(WinPress::Up) };
}

/// A Windows key press while Start is kept closed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WinPress {
    Up,
    /// This key is down, kept from Windows: nothing else has been pressed with it.
    HeldBack(u16),
    /// Windows was sent the press, just ahead of the key that joined it.
    PassedOn,
    /// Joined by L: the launcher locked the computer, since Windows ignores a sent Win+L.
    Locked,
}

/// Sends these key events as if typed.
pub(crate) fn send_keys<const N: usize>(keys: [(u16, KEYBD_EVENT_FLAGS); N]) {
    let inputs = keys.map(|(vk, flags)| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    });
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
}

/// Sends the unassigned key's press and release, then the modifier's release.
fn release_without_effect(modifier_vk: u16) {
    let extended = [VK_LWIN.0, VK_RWIN.0, VK_RMENU.0, VK_RCONTROL.0].contains(&modifier_vk);
    let release = if extended { KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY } else { KEYEVENTF_KEYUP };
    send_keys([(UNASSIGNED_KEY, KEYBD_EVENT_FLAGS(0)), (UNASSIGNED_KEY, KEYEVENTF_KEYUP), (modifier_vk, release)]);
}

const NO_KEY: u16 = 0xFF;
const KEY_L: u16 = 0x4C;

/// While Start is kept closed, holds a Windows key press back from Windows until another
/// key joins it, then sends Windows the press followed by that key. Returns whether this
/// key event is kept from Windows.
fn hold_back_windows_key(info: &KBDLLHOOKSTRUCT, down: bool) -> bool {
    if !KEEP_START_CLOSED.load(Ordering::Relaxed) {
        return false;
    }
    let vk = info.vkCode as u16;
    let press = WIN_PRESS.get();
    if Modifier::of_key(vk) == Some(Modifier::Win) {
        if down {
            if press == WinPress::Locked {
                // Its release came on the lock screen, where the hook sees no keys.
                DETECTOR.with(|detector| *detector.borrow_mut() = None);
            }
            if press != WinPress::PassedOn {
                WIN_PRESS.set(WinPress::HeldBack(vk));
            }
            return press != WinPress::PassedOn;
        }
        WIN_PRESS.set(WinPress::Up);
        return press != WinPress::PassedOn;
    }
    let WinPress::HeldBack(windows_key) = press else { return false };
    // A modifier joining goes to Windows alone and Win stays held back, so a mash that
    // catches Ctrl or Alt does not hand Windows a Win press. 0xFF is no key (some
    // keyboards send it for Fn).
    if !down || Modifier::of_key(vk).is_some() || vk == NO_KEY {
        return false;
    }
    if vk == KEY_L {
        WIN_PRESS.set(WinPress::Locked);
        event_log::write("Win+L: locked the computer");
        unsafe {
            let _ = LockWorkStation();
        }
        return true;
    }
    WIN_PRESS.set(WinPress::PassedOn);
    PASSED_ON_AT_TICK.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
    event_log::write(format_args!("Win+{} passed on to Windows", shortcut::key_name(vk)));
    let extended = if info.flags.0 & LLKHF_EXTENDED.0 != 0 { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    send_keys([(windows_key, KEYEVENTF_EXTENDEDKEY), (vk, extended)]);
    true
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
/// `held_back`: `hold_back_windows_key` kept this event from Windows, so a tap needs no
/// masking.
fn watch_for_tap(vk: u16, down: bool, held_back: bool) -> Option<LRESULT> {
    let Some(Shortcut::Tap(key)) = *lock(&SHORTCUT) else { return None };
    let now = Instant::now();
    DETECTOR.with(|slot| {
        let mut slot = slot.borrow_mut();
        let detector = match slot.as_mut() {
            Some(detector) if detector.key() == key => detector,
            _ => slot.insert(TapDetector::new(key)),
        };
        if down {
            detector.on_key_down(vk, now);
            return None;
        }
        match detector.on_key_up(vk, now)? {
            TapKeyRelease::Tap { held } => {
                let kept_from_windows = key.acts_when_pressed_alone();
                if kept_from_windows && !held_back {
                    release_without_effect(vk);
                }
                if held_back {
                    HELD_BACK_TAP_AT_TICK.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
                }
                HOTKEY_THREAD.post(TAP_TOGGLE_MESSAGE);
                let kept = match key {
                    _ if held_back => "; Windows never saw it",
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
                let to = if held_back { "kept from Windows" } else { "passed on to Windows" };
                event_log::write(format_args!("{} released, {how}; {to}", key.name()));
                None
            }
        }
    })
}

/// Whether Start is kept closed: the hook holds every Win press back from Windows.
pub fn keeps_start_closed() -> bool {
    KEEP_START_CLOSED.load(Ordering::Relaxed)
}

/// Whether Start, coming to the front now, opened by itself after a held-back Win tap
/// rather than for a Win shortcut the user pressed.
pub fn start_would_be_unasked() -> bool {
    let now = unsafe { GetTickCount64() };
    let tapped_at = HELD_BACK_TAP_AT_TICK.load(Ordering::Relaxed);
    let passed_on_at = PASSED_ON_AT_TICK.load(Ordering::Relaxed);
    keeps_start_closed()
        && tapped_at != 0
        && now.saturating_sub(tapped_at) < UNASKED_START_MS
        && now.saturating_sub(passed_on_at) >= UNASKED_START_MS
}

/// Whether the hook has seen a Windows key go down and not yet come up.
pub fn windows_key_held() -> bool {
    WINDOWS_KEY_HELD.load(Ordering::Relaxed)
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let started = Instant::now();
    let answer = unsafe { answer_key_event(code, wparam, lparam) };
    let took = started.elapsed().as_millis();
    if took >= SLOW_HOOK_MS {
        event_log::write(format_args!("keyboard hook took {took} ms to answer a key event"));
    }
    answer
}

/// Logs a key event in the second after the launcher shows, and any Windows key event
/// that a program sent rather than the keyboard, to find what opens Start while the hook
/// holds Win back. Character keys are logged without saying which.
fn log_key_near_showing(vk: u16, down: bool, injected: bool) {
    const NEAR_SHOWING_MS: u64 = 1000;
    let windows_key = Modifier::of_key(vk) == Some(Modifier::Win);
    let since_shown = dismiss::ms_since_shown().filter(|ms| *ms <= NEAR_SHOWING_MS);
    if windows_key && !injected || !(since_shown.is_some() || windows_key && injected) {
        return;
    }
    let is_character = matches!(vk, 0x30..=0x5A | 0xBA..=0xC0 | 0xDB..=0xDF | 0x60..=0x6F | 0x20);
    let key = if is_character { "a character key".to_string() } else { shortcut::key_name(vk) };
    let what = if down { "down" } else { "up" };
    let source = if injected { "sent by a program" } else { "from the keyboard" };
    let when = since_shown.map(|ms| format!(", {ms} ms after showing")).unwrap_or_default();
    event_log::write(format_args!("{key} {what}, {source}{when}"));
}

unsafe fn answer_key_event(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = info.flags.0 & LLKHF_INJECTED.0 != 0;
        let down = match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
            WM_KEYUP | WM_SYSKEYUP => Some(false),
            _ => None,
        };
        if let Some(down) = down {
            log_key_near_showing(info.vkCode as u16, down, injected);
        }
        if let (false, Some(down)) = (injected, down) {
            let vk = info.vkCode as u16;
            let windows_key = Modifier::of_key(vk) == Some(Modifier::Win);
            let late_ms = unsafe { GetTickCount() }.wrapping_sub(info.time);
            if windows_key && late_ms >= LATE_HOOK_MS {
                let what = if down { "press" } else { "release" };
                event_log::write(format_args!("keyboard hook reached a Windows key {what} {late_ms} ms after it happened"));
            }
            let was_held = windows_key && WINDOWS_KEY_HELD.swap(down, Ordering::Relaxed);
            if windows_key && down && !was_held {
                let front = unsafe { GetForegroundWindow() }.0 as isize;
                event_log::write_later(move || {
                    format!("Windows key down; {} in front", event_log::describe_window(HWND(front as *mut _)))
                });
            }
            if let Some(decision) = record_key(vk, down) {
                match decision {
                    KeyDecision::PassOn => {}
                    KeyDecision::Swallow => return LRESULT(1),
                    KeyDecision::ReleaseWithoutEffect => {
                        release_without_effect(vk);
                        return LRESULT(1);
                    }
                }
            } else {
                let held_back = hold_back_windows_key(info, down);
                if let Some(swallowed) = watch_for_tap(vk, down, held_back) {
                    return swallowed;
                }
                if held_back {
                    return LRESULT(1);
                }
            }
            if windows_key && !down {
                // `dismiss` ignores windows coming to the front while a Windows key is down.
                dismiss::recheck_front_window();
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Registers the combination in `SHORTCUT`, replacing the one registered before.
fn register_combination() {
    unsafe {
        let _ = UnregisterHotKey(None, COMBINATION_HOTKEY_ID);
    }
    let Some(shortcut @ Shortcut::Combination { modifiers, key }) = *lock(&SHORTCUT) else {
        REGISTRATION_FAILED.store(false, Ordering::Relaxed);
        return;
    };
    let flags = modifiers.hotkey_flags() | MOD_NOREPEAT;
    let registered = unsafe { RegisterHotKey(None, COMBINATION_HOTKEY_ID, flags, u32::from(key)) }.is_ok();
    REGISTRATION_FAILED.store(!registered, Ordering::Relaxed);
    if registered {
        event_log::write(format_args!("launch shortcut {shortcut} registered"));
    } else {
        event_log::write(format_args!("launch shortcut {shortcut} refused: Windows or another program has it"));
    }
}

fn store(hotkeys: &Hotkeys) {
    *lock(&SHORTCUT) = Some(hotkeys.launch_with);
    let win_tap = hotkeys.launch_with == Shortcut::Tap(Modifier::Win);
    KEEP_START_CLOSED.store(win_tap && hotkeys.keep_start_closed, Ordering::Relaxed);
}

pub fn spawn(hotkeys: &Hotkeys) {
    store(hotkeys);
    std::thread::Builder::new()
        .name("hotkeys".into())
        .spawn(|| unsafe {
            HOTKEY_THREAD.register_current();
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            let mut hook = install_keyboard_hook();
            SetTimer(None, 0, HOOK_REINSTALL_MS, None);
            register_combination();

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                match msg.message {
                    WM_HOTKEY if msg.wParam.0 as i32 == COMBINATION_HOTKEY_ID => {
                        if RECORDER.with(|r| r.borrow().is_none()) {
                            signal::request_toggle(ToggleSource::ShortcutCombination);
                        }
                    }
                    TAP_TOGGLE_MESSAGE => signal::request_toggle(ToggleSource::ShortcutTap),
                    WM_TIMER => hook = reinstall_keyboard_hook(hook),
                    RELOAD_SHORTCUT_MESSAGE => register_combination(),
                    START_RECORDING_MESSAGE => RECORDER.with(|r| *r.borrow_mut() = Some(Recorder::default())),
                    STOP_RECORDING_MESSAGE => RECORDER.with(|r| {
                        // A recorder with its shortcut stays until it has released the keys it holds back.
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

fn install_keyboard_hook() -> Option<HHOOK> {
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), None, 0) };
    if let Err(error) = &hook {
        event_log::write(format_args!("keyboard hook could not be installed: {error}"));
    }
    hook.ok()
}

/// Removes the keyboard hook and installs it again, logging when Windows had already removed it.
fn reinstall_keyboard_hook(hook: Option<HHOOK>) -> Option<HHOOK> {
    if let Some(hook) = hook
        && unsafe { UnhookWindowsHookEx(hook) }.is_err()
    {
        event_log::write("keyboard hook was no longer installed (Windows removes one that answers too slowly); installed again");
    }
    install_keyboard_hook()
}

/// Applies a changed shortcut to the running hotkey thread.
pub fn apply(hotkeys: &Hotkeys) {
    store(hotkeys);
    HOTKEY_THREAD.post(RELOAD_SHORTCUT_MESSAGE);
}

/// Whether the hotkey thread was started; it is not with `--no-hotkeys` or in test mode.
pub fn is_running() -> bool {
    HOTKEY_THREAD.is_running()
}

/// Whether Windows refused the combination last registered.
pub fn registration_failed() -> bool {
    REGISTRATION_FAILED.load(Ordering::Relaxed)
}

/// Records the next shortcut pressed, instead of acting on any; `take_recording_outcome`
/// gives it.
pub fn start_recording() {
    let _ = RECORDING_OUTCOME.take();
    HOTKEY_THREAD.post(START_RECORDING_MESSAGE);
}

pub fn stop_recording() {
    HOTKEY_THREAD.post(STOP_RECORDING_MESSAGE);
}

pub fn take_recording_outcome() -> Option<RecordingOutcome> {
    RECORDING_OUTCOME.take()
}

/// Hands a recording's outcome to the settings page, as the hook does; test mode,
/// which has no hook, calls it for its `record-shortcut` step.
pub fn deliver_recording_outcome(outcome: RecordingOutcome) {
    RECORDING_OUTCOME.send(outcome);
}
