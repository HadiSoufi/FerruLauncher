//! Messages between threads: requests to show or hide the launcher, raised from the
//! hotkey thread, the dismiss thread and the second-instance listener and picked up by
//! the UI in `App::logic`, and the message queues of the hotkey and dismiss threads.

use crate::window;
use std::sync::{
    Mutex, MutexGuard, OnceLock,
    atomic::{AtomicIsize, AtomicU32, Ordering},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::PostThreadMessageW,
};

static UI_CONTEXT: OnceLock<eframe::egui::Context> = OnceLock::new();
/// The launcher window's raw handle; 0 until it exists.
static LAUNCHER_WINDOW: AtomicIsize = AtomicIsize::new(0);
static TOGGLE_REQUESTED: Mailbox<ToggleSource> = Mailbox::new();
static HIDE_REQUESTED: Mailbox<HideReason> = Mailbox::new();

/// What asked to show or hide the launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToggleSource {
    ShortcutTap,
    ShortcutCombination,
    SecondCopy,
    StartedWithShow,
}

impl ToggleSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::ShortcutTap => "a tap of the launch key",
            Self::ShortcutCombination => "the launch shortcut",
            Self::SecondCopy => "a second copy started with --toggle or --show",
            Self::StartedWithShow => "starting with --show",
        }
    }
}

/// Why the dismiss thread wants the launcher hidden. Windows are raw handles, since
/// HWND cannot cross threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HideReason {
    ClickedOutside { on: isize },
    OtherWindowInFront { window: isize },
}

/// Locks `mutex` whether or not a thread panicked while holding it.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A value left for the UI; a later one replaces one not yet taken.
pub struct Mailbox<T>(Mutex<Option<T>>);

impl<T> Mailbox<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Leaves `value` and wakes the UI.
    pub fn send(&self, value: T) {
        self.leave(value);
        wake_ui();
    }

    fn leave(&self, value: T) {
        *lock(&self.0) = Some(value);
    }

    pub fn take(&self) -> Option<T> {
        lock(&self.0).take()
    }
}

/// A thread running a message loop, which other threads post messages to.
pub struct MessageThread(AtomicU32);

impl MessageThread {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Call on the thread itself. Posts before this are dropped.
    pub fn register_current(&self) {
        self.0.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        self.0.load(Ordering::SeqCst) != 0
    }

    pub fn post(&self, message: u32) {
        let thread = self.0.load(Ordering::SeqCst);
        if thread != 0 {
            unsafe {
                let _ = PostThreadMessageW(thread, message, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Called once the UI exists, so requests can wake it.
pub fn set_ui(ctx: eframe::egui::Context, launcher_window: Option<HWND>) {
    let _ = UI_CONTEXT.set(ctx);
    LAUNCHER_WINDOW.store(launcher_window.map_or(0, |hwnd| hwnd.0 as isize), Ordering::SeqCst);
}

pub fn wake_ui() {
    if let Some(ctx) = UI_CONTEXT.get() {
        ctx.request_repaint();
    }
}

/// Wakes the UI to show the launcher, without the wait `wake_ui` has while it is hidden.
pub fn wake_ui_to_show() {
    let hwnd = HWND(LAUNCHER_WINDOW.load(Ordering::SeqCst) as *mut _);
    if hwnd.0.is_null() || window::is_visible(hwnd) {
        wake_ui();
    } else {
        window::wake_unseen(hwnd);
    }
}

/// Asks the UI to show the launcher if hidden, or hide it if shown.
pub fn request_toggle(source: ToggleSource) {
    TOGGLE_REQUESTED.leave(source);
    wake_ui_to_show();
}

pub fn take_toggle_request() -> Option<ToggleSource> {
    TOGGLE_REQUESTED.take()
}

pub fn request_hide(reason: HideReason) {
    HIDE_REQUESTED.send(reason);
}

pub fn take_hide_request() -> Option<HideReason> {
    HIDE_REQUESTED.take()
}
