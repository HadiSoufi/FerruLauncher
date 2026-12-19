//! Requests to show or hide the launcher, raised from the hotkey thread, the dismiss
//! thread and the second-instance listener, and picked up by the UI in `App::logic`.

use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU8, Ordering},
};

static UI_CONTEXT: OnceLock<eframe::egui::Context> = OnceLock::new();
/// A `ToggleSource` as its number, or `NO_TOGGLE`.
static TOGGLE_REQUESTED: AtomicU8 = AtomicU8::new(NO_TOGGLE);
static HIDE_REQUESTED: Mutex<Option<HideReason>> = Mutex::new(None);

const NO_TOGGLE: u8 = 0;

/// What asked to show or hide the launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ToggleSource {
    /// The launch-with shortcut, a modifier tapped on its own.
    ShortcutTap = 1,
    /// The launch-with shortcut, a combination of keys.
    ShortcutCombination = 2,
    /// `launcher --toggle` or `--show` started while the launcher was running.
    SecondCopy = 3,
    /// This copy was started with `--show`.
    StartedWithShow = 4,
}

impl ToggleSource {
    fn from_number(n: u8) -> Option<Self> {
        match n {
            1 => Some(Self::ShortcutTap),
            2 => Some(Self::ShortcutCombination),
            3 => Some(Self::SecondCopy),
            4 => Some(Self::StartedWithShow),
            _ => None,
        }
    }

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

/// Called once the UI exists, so requests can wake it.
pub fn set_ui_context(ctx: eframe::egui::Context) {
    let _ = UI_CONTEXT.set(ctx);
}

pub fn wake_ui() {
    if let Some(ctx) = UI_CONTEXT.get() {
        ctx.request_repaint();
    }
}

/// Asks the UI to show the launcher if hidden, or hide it if shown.
pub fn request_toggle(source: ToggleSource) {
    TOGGLE_REQUESTED.store(source as u8, Ordering::SeqCst);
    wake_ui();
}

/// Once per request.
pub fn take_toggle_request() -> Option<ToggleSource> {
    ToggleSource::from_number(TOGGLE_REQUESTED.swap(NO_TOGGLE, Ordering::SeqCst))
}

/// Asks the UI to hide the launcher. A later request replaces an earlier one not yet taken.
pub fn request_hide(reason: HideReason) {
    if let Ok(mut slot) = HIDE_REQUESTED.lock() {
        *slot = Some(reason);
    }
    wake_ui();
}

/// Once per request.
pub fn take_hide_request() -> Option<HideReason> {
    HIDE_REQUESTED.lock().ok().and_then(|mut slot| slot.take())
}
