//! The key that asks AI about the typed query, inside the launcher: its name in the
//! settings file ("Tab", "Ctrl+Space") and the key and modifiers it stands for.

use egui::{Key, Modifiers};

pub const DEFAULT: &str = "Tab";

#[derive(Clone, Copy, PartialEq)]
pub struct AskKey {
    pub modifiers: Modifiers,
    pub key: Key,
}

impl AskKey {
    /// The key named in the settings file; Tab when the name is not one.
    pub fn from_name(name: &str) -> AskKey {
        let parse = || {
            let mut modifiers = Modifiers::NONE;
            let mut parts = name.split('+').map(str::trim).peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    return Some(AskKey { modifiers, key: Key::from_name(part)? });
                }
                match part {
                    "Ctrl" => modifiers |= Modifiers::CTRL,
                    "Alt" => modifiers |= Modifiers::ALT,
                    "Shift" => modifiers |= Modifiers::SHIFT,
                    _ => return None,
                }
            }
            None
        };
        parse().unwrap_or(AskKey { modifiers: Modifiers::NONE, key: Key::Tab })
    }

    /// Its keys as key caps, such as ["Ctrl", "Space"].
    pub fn key_names(&self) -> Vec<String> {
        let held = [(self.modifiers.ctrl, "Ctrl"), (self.modifiers.alt, "Alt"), (self.modifiers.shift, "Shift")];
        held.iter().filter(|(on, _)| *on).map(|(_, name)| name.to_string()).chain([self.key.name().to_string()]).collect()
    }

    pub fn name(&self) -> String {
        self.key_names().join("+")
    }

    /// The key pressed while recording, or why it cannot ask: the search box already uses
    /// it, or it types.
    pub fn from_press(key: Key, modifiers: Modifiers) -> Result<AskKey, &'static str> {
        let modifiers = Modifiers { ctrl: modifiers.ctrl || modifiers.command, alt: modifiers.alt, shift: modifiers.shift, ..Modifiers::NONE };
        let pressed = AskKey { modifiers, key };
        let plain = !modifiers.ctrl && !modifiers.alt;
        let types = key.symbol_or_name().chars().count() == 1 || key == Key::Space;
        let edits_or_moves = matches!(
            key,
            Key::Backspace | Key::Delete | Key::Enter | Key::Escape | Key::Home | Key::End | Key::PageUp | Key::PageDown
                | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Insert
        );
        let taken = [
            (Modifiers::SHIFT, Key::Tab),
            (Modifiers::CTRL, Key::Enter),
            (Modifiers::CTRL | Modifiers::SHIFT, Key::Enter),
            (Modifiers::CTRL, Key::P),
            (Modifiers::CTRL, Key::S),
            (Modifiers::CTRL, Key::Comma),
            (Modifiers::CTRL, Key::Tab),
            (Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
            (Modifiers::CTRL, Key::A),
            (Modifiers::CTRL, Key::C),
            (Modifiers::CTRL, Key::V),
            (Modifiers::CTRL, Key::X),
            (Modifiers::CTRL, Key::Z),
            (Modifiers::CTRL, Key::Y),
        ];
        if plain && (types || edits_or_moves) {
            Err("That key types or moves in the search box")
        } else if taken.contains(&(modifiers, key)) {
            Err("The launcher already uses that shortcut")
        } else {
            Ok(pressed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for name in ["Tab", "Ctrl+Space", "Ctrl+Shift+K", "Alt+F2"] {
            assert_eq!(AskKey::from_name(name).name(), name);
        }
        assert_eq!(AskKey::from_name("nonsense").name(), DEFAULT);
    }

    #[test]
    fn keys_the_search_box_uses_are_refused() {
        assert!(AskKey::from_press(Key::A, Modifiers::NONE).is_err());
        assert!(AskKey::from_press(Key::Space, Modifiers::SHIFT).is_err());
        assert!(AskKey::from_press(Key::Enter, Modifiers::CTRL).is_err());
        assert!(AskKey::from_press(Key::Tab, Modifiers::SHIFT).is_err());
        assert!(AskKey::from_press(Key::Tab, Modifiers::NONE).is_ok());
        assert!(AskKey::from_press(Key::Space, Modifiers::CTRL).is_ok());
        assert!(AskKey::from_press(Key::F2, Modifiers::NONE).is_ok());
    }
}
