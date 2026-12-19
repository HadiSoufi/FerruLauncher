//! The shortcut that opens the launcher: a modifier key tapped on its own, or modifier
//! keys held with another key. Its names and its form in the settings file ("Win",
//! "Alt+Space", "Ctrl+Shift+K"), and `Recorder`, which turns the keys the keyboard hook
//! sees into a shortcut.

use serde::{Deserialize, Serialize};
use std::fmt;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F24, VK_HOME, VK_INSERT,
    VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_NUMPAD0, VK_NUMPAD9, VK_OEM_1, VK_OEM_2,
    VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS,
    VK_PAUSE, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT,
    VK_SPACE, VK_TAB, VK_UP,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Win,
}

impl Modifier {
    /// In the order shortcuts name them.
    pub const ALL: [Modifier; 4] = [Modifier::Ctrl, Modifier::Alt, Modifier::Shift, Modifier::Win];

    pub fn name(self) -> &'static str {
        match self {
            Modifier::Ctrl => "Ctrl",
            Modifier::Alt => "Alt",
            Modifier::Shift => "Shift",
            Modifier::Win => "Win",
        }
    }

    /// The modifier a key belongs to; the keyboard hook reports left and right keys.
    pub fn of_key(vk: u16) -> Option<Modifier> {
        match VIRTUAL_KEY(vk) {
            VK_LCONTROL | VK_RCONTROL | VK_CONTROL => Some(Modifier::Ctrl),
            VK_LMENU | VK_RMENU | VK_MENU => Some(Modifier::Alt),
            VK_LSHIFT | VK_RSHIFT | VK_SHIFT => Some(Modifier::Shift),
            VK_LWIN | VK_RWIN => Some(Modifier::Win),
            _ => None,
        }
    }

    /// Windows acts on this key being pressed and released with nothing between: Win
    /// opens Start, Alt moves focus to the menu bar.
    pub fn acts_when_pressed_alone(self) -> bool {
        matches!(self, Modifier::Win | Modifier::Alt)
    }
}

/// Which modifier keys are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl Modifiers {
    pub fn has(&self, modifier: Modifier) -> bool {
        match modifier {
            Modifier::Ctrl => self.ctrl,
            Modifier::Alt => self.alt,
            Modifier::Shift => self.shift,
            Modifier::Win => self.win,
        }
    }

    pub fn set(&mut self, modifier: Modifier, held: bool) {
        match modifier {
            Modifier::Ctrl => self.ctrl = held,
            Modifier::Alt => self.alt = held,
            Modifier::Shift => self.shift = held,
            Modifier::Win => self.win = held,
        }
    }

    pub fn is_empty(&self) -> bool {
        !(self.ctrl || self.alt || self.shift || self.win)
    }

    fn held(self) -> impl Iterator<Item = Modifier> {
        Modifier::ALL.into_iter().filter(move |m| self.has(*m))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Shortcut {
    /// The modifier pressed and released with no other key.
    Tap(Modifier),
    /// `key` (a virtual-key code) pressed while `modifiers` are held.
    Combination { modifiers: Modifiers, key: u16 },
}

impl Default for Shortcut {
    fn default() -> Self {
        Shortcut::Tap(Modifier::Win)
    }
}

impl Shortcut {
    /// Why this shortcut is not allowed, if it is not.
    pub fn problem(&self) -> Option<&'static str> {
        match self {
            Shortcut::Combination { modifiers, key } if modifiers.is_empty() && !is_function_key(*key) => {
                Some("Hold Ctrl, Alt, Shift or Win with that key, so it can still be typed.")
            }
            _ => None,
        }
    }

    /// Its keys' names in order, as on key caps: ["Ctrl", "Shift", "K"].
    pub fn key_names(&self) -> Vec<String> {
        match self {
            Shortcut::Tap(modifier) => vec![modifier.name().to_string()],
            Shortcut::Combination { modifiers, key } => {
                modifiers.held().map(|m| m.name().to_string()).chain(std::iter::once(key_name(*key))).collect()
            }
        }
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.key_names().join("+"))
    }
}

impl From<Shortcut> for String {
    fn from(shortcut: Shortcut) -> String {
        shortcut.to_string()
    }
}

impl TryFrom<String> for Shortcut {
    type Error = String;

    /// "Win" taps Win; "Ctrl+Shift+K" holds Ctrl and Shift and presses K.
    fn try_from(text: String) -> Result<Self, String> {
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let modifier_named = |name: &str| Modifier::ALL.into_iter().find(|m| m.name().eq_ignore_ascii_case(name));
        if let [only] = parts.as_slice()
            && let Some(modifier) = modifier_named(only)
        {
            return Ok(Shortcut::Tap(modifier));
        }
        let Some((key, held)) = parts.split_last() else { return Err(format!("no keys in shortcut {text:?}")) };
        let mut modifiers = Modifiers::default();
        for name in held {
            let modifier = modifier_named(name).ok_or_else(|| format!("{name:?} in shortcut {text:?} is not Ctrl, Alt, Shift or Win"))?;
            modifiers.set(modifier, true);
        }
        let key = key_from_name(key).ok_or_else(|| format!("unknown key {key:?} in shortcut {text:?}"))?;
        Ok(Shortcut::Combination { modifiers, key })
    }
}

fn is_function_key(vk: u16) -> bool {
    (VK_F1.0..=VK_F24.0).contains(&vk)
}

/// Keys named other than by their own character.
const NAMED_KEYS: &[(VIRTUAL_KEY, &str)] = &[
    (VK_SPACE, "Space"),
    (VK_RETURN, "Enter"),
    (VK_TAB, "Tab"),
    (VK_BACK, "Backspace"),
    (VK_ESCAPE, "Esc"),
    (VK_DELETE, "Delete"),
    (VK_INSERT, "Insert"),
    (VK_HOME, "Home"),
    (VK_END, "End"),
    (VK_PRIOR, "PageUp"),
    (VK_NEXT, "PageDown"),
    (VK_LEFT, "Left"),
    (VK_RIGHT, "Right"),
    (VK_UP, "Up"),
    (VK_DOWN, "Down"),
    (VK_PAUSE, "Pause"),
    (VK_SCROLL, "ScrollLock"),
    (VK_SNAPSHOT, "PrintScreen"),
    (VK_OEM_1, ";"),
    (VK_OEM_PLUS, "="),
    (VK_OEM_COMMA, ","),
    (VK_OEM_MINUS, "-"),
    (VK_OEM_PERIOD, "."),
    (VK_OEM_2, "/"),
    (VK_OEM_3, "`"),
    (VK_OEM_4, "["),
    (VK_OEM_5, "\\"),
    (VK_OEM_6, "]"),
    (VK_OEM_7, "'"),
];

/// A key's name in shortcuts: its letter or digit, F1–F24, Num0–Num9, a name from
/// `NAMED_KEYS`, or "Key" and its virtual-key code for a key with none of those.
pub fn key_name(vk: u16) -> String {
    if let Some((_, name)) = NAMED_KEYS.iter().find(|(key, _)| key.0 == vk) {
        return (*name).to_string();
    }
    match vk {
        _ if (u16::from(b'A')..=u16::from(b'Z')).contains(&vk) || (u16::from(b'0')..=u16::from(b'9')).contains(&vk) => {
            char::from(vk as u8).to_string()
        }
        _ if is_function_key(vk) => format!("F{}", vk - VK_F1.0 + 1),
        _ if (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&vk) => format!("Num{}", vk - VK_NUMPAD0.0),
        _ => format!("Key{vk}"),
    }
}

fn key_from_name(name: &str) -> Option<u16> {
    if let Some((key, _)) = NAMED_KEYS.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)) {
        return Some(key.0);
    }
    let upper = name.to_ascii_uppercase();
    if let [c] = upper.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        return Some(u16::from(*c));
    }
    let number_after = |prefix: &str| upper.strip_prefix(prefix).and_then(|n| n.parse::<u16>().ok());
    if let Some(n) = number_after("F").filter(|n| (1..=24).contains(n)) {
        return Some(VK_F1.0 + n - 1);
    }
    if let Some(n) = number_after("NUM").filter(|n| *n <= 9) {
        return Some(VK_NUMPAD0.0 + n);
    }
    number_after("KEY")
}

/// How a recording ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingOutcome {
    Recorded(Shortcut),
    /// Esc was pressed on its own.
    Cancelled,
}

/// What the keyboard hook does with a key event while recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyDecision {
    PassOn,
    /// Kept from Windows and every app.
    Swallow,
    /// The release of Win or Alt, which Windows would act on (Start, the menu bar): it is
    /// swallowed, and an unassigned key and a fresh release are sent in its place.
    ReleaseWithoutEffect,
}

/// Turns the keys pressed while recording into a shortcut. It goes on seeing keys after
/// the shortcut is recorded, until the recorded key's release has been swallowed and
/// any Win or Alt held with it released without effect.
#[derive(Default)]
pub struct Recorder {
    held: Modifiers,
    /// The one modifier held, with nothing else pressed since it went down: its
    /// release records a tap.
    lone_modifier: Option<Modifier>,
    outcome: Option<RecordingOutcome>,
    /// The recorded key, whose release is swallowed like its press.
    swallow_release_of: Option<u16>,
    /// Win and Alt held when a combination was recorded. Windows saw them go down but
    /// not the swallowed key, so it would act on their release.
    release_without_effect: Modifiers,
}

impl Recorder {
    pub fn outcome(&self) -> Option<RecordingOutcome> {
        self.outcome
    }

    /// Recorded, and nothing left to swallow or release without effect.
    pub fn finished(&self) -> bool {
        self.outcome.is_some() && self.swallow_release_of.is_none() && self.release_without_effect.is_empty()
    }

    pub fn on_key_down(&mut self, vk: u16) -> KeyDecision {
        if let Some(modifier) = Modifier::of_key(vk) {
            // Key repeat sends more presses while held; only the first one counts.
            if self.outcome.is_none() && !self.held.has(modifier) {
                self.lone_modifier = if self.held.is_empty() { Some(modifier) } else { None };
            }
            self.held.set(modifier, true);
            return KeyDecision::PassOn;
        }
        if self.outcome.is_some() {
            return KeyDecision::PassOn;
        }
        self.lone_modifier = None;
        self.swallow_release_of = Some(vk);
        if vk == VK_ESCAPE.0 && self.held.is_empty() {
            self.outcome = Some(RecordingOutcome::Cancelled);
        } else {
            self.outcome = Some(RecordingOutcome::Recorded(Shortcut::Combination { modifiers: self.held, key: vk }));
            self.release_without_effect = Modifiers { win: self.held.win, alt: self.held.alt, ..Modifiers::default() };
        }
        KeyDecision::Swallow
    }

    pub fn on_key_up(&mut self, vk: u16) -> KeyDecision {
        let Some(modifier) = Modifier::of_key(vk) else {
            if self.swallow_release_of == Some(vk) {
                self.swallow_release_of = None;
                return KeyDecision::Swallow;
            }
            return KeyDecision::PassOn;
        };
        self.held.set(modifier, false);
        if self.outcome.is_none() {
            let tapped = self.lone_modifier.take() == Some(modifier);
            if tapped {
                self.outcome = Some(RecordingOutcome::Recorded(Shortcut::Tap(modifier)));
                if modifier.acts_when_pressed_alone() {
                    return KeyDecision::ReleaseWithoutEffect;
                }
            }
            return KeyDecision::PassOn;
        }
        if self.release_without_effect.has(modifier) {
            self.release_without_effect.set(modifier, false);
            return KeyDecision::ReleaseWithoutEffect;
        }
        KeyDecision::PassOn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_K: u16 = b'K' as u16;

    fn parse(text: &str) -> Shortcut {
        Shortcut::try_from(text.to_string()).unwrap()
    }

    #[test]
    fn shortcuts_read_back_as_written() {
        for text in ["Win", "Ctrl", "Alt+Space", "Ctrl+Shift+K", "Win+F13", "Ctrl+Alt+Num4", "Alt+`", "Ctrl+Key255"] {
            assert_eq!(parse(text).to_string(), text);
        }
        assert_eq!(parse("ctrl + shift + k"), parse("Ctrl+Shift+K"));
        assert_eq!(parse("Win"), Shortcut::Tap(Modifier::Win));
        assert!(Shortcut::try_from("Ctrl+Nonsense".to_string()).is_err());
        assert!(Shortcut::try_from("K+Ctrl".to_string()).is_err());
    }

    #[test]
    fn plain_keys_need_a_modifier_except_function_keys() {
        assert!(parse("K").problem().is_some());
        assert!(parse("Space").problem().is_some());
        assert!(parse("F13").problem().is_none());
        assert!(parse("Ctrl+K").problem().is_none());
        assert!(parse("Shift").problem().is_none());
    }

    #[test]
    fn a_modifier_alone_records_a_tap() {
        let mut r = Recorder::default();
        assert_eq!(r.on_key_down(VK_LWIN.0), KeyDecision::PassOn);
        assert_eq!(r.on_key_down(VK_LWIN.0), KeyDecision::PassOn, "key repeat");
        assert_eq!(r.on_key_up(VK_LWIN.0), KeyDecision::ReleaseWithoutEffect, "Start kept shut");
        assert_eq!(r.outcome(), Some(RecordingOutcome::Recorded(Shortcut::Tap(Modifier::Win))));
        assert!(r.finished());

        let mut r = Recorder::default();
        r.on_key_down(VK_RCONTROL.0);
        assert_eq!(r.on_key_up(VK_RCONTROL.0), KeyDecision::PassOn, "a Ctrl tap does nothing in Windows");
        assert_eq!(r.outcome(), Some(RecordingOutcome::Recorded(Shortcut::Tap(Modifier::Ctrl))));
    }

    #[test]
    fn a_combination_swallows_its_key_and_releases_win_without_effect() {
        let mut r = Recorder::default();
        r.on_key_down(VK_LWIN.0);
        r.on_key_down(VK_LSHIFT.0);
        assert_eq!(r.on_key_down(KEY_K), KeyDecision::Swallow);
        let expected = Shortcut::Combination { modifiers: Modifiers { win: true, shift: true, ..Modifiers::default() }, key: KEY_K };
        assert_eq!(r.outcome(), Some(RecordingOutcome::Recorded(expected)));
        assert!(!r.finished());
        assert_eq!(r.on_key_up(KEY_K), KeyDecision::Swallow);
        assert_eq!(r.on_key_up(VK_LSHIFT.0), KeyDecision::PassOn);
        assert_eq!(r.on_key_up(VK_LWIN.0), KeyDecision::ReleaseWithoutEffect);
        assert!(r.finished());
    }

    #[test]
    fn two_modifiers_without_a_key_record_nothing() {
        let mut r = Recorder::default();
        r.on_key_down(VK_LCONTROL.0);
        r.on_key_down(VK_LSHIFT.0);
        r.on_key_up(VK_LSHIFT.0);
        r.on_key_up(VK_LCONTROL.0);
        assert_eq!(r.outcome(), None);
    }

    #[test]
    fn escape_alone_cancels_but_with_a_modifier_is_recorded() {
        let mut r = Recorder::default();
        assert_eq!(r.on_key_down(VK_ESCAPE.0), KeyDecision::Swallow);
        assert_eq!(r.outcome(), Some(RecordingOutcome::Cancelled));
        assert_eq!(r.on_key_up(VK_ESCAPE.0), KeyDecision::Swallow);
        assert!(r.finished());

        let mut r = Recorder::default();
        r.on_key_down(VK_LCONTROL.0);
        r.on_key_down(VK_ESCAPE.0);
        assert_eq!(r.outcome(), Some(RecordingOutcome::Recorded(parse("Ctrl+Esc"))));
    }

    #[test]
    fn keys_after_the_recording_pass_on() {
        let mut r = Recorder::default();
        r.on_key_down(VK_LCONTROL.0);
        r.on_key_down(KEY_K);
        assert_eq!(r.on_key_down(b'J' as u16), KeyDecision::PassOn);
        assert_eq!(r.on_key_up(b'J' as u16), KeyDecision::PassOn);
    }
}
