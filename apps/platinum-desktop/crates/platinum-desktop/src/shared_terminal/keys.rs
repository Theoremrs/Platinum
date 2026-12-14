//! A GPUI keystroke as the inputs the shared workbench reads: the key the platform
//! reported, the chord by the key's position, and the text it typed.
//!
//! The web root reads a DOM `KeyboardEvent` (`key`, `code`); GPUI gives the key by
//! position (`key`, lowercase) and what it typed (`key_char`), so the two roles
//! swap places here: the positional chord comes from `key`, the reported character
//! from `key_char`.

use std::str::FromStr as _;

use keybinds::{Key, KeyInput, Mods};
use theorem_workbench_core::keys::Platform;

/// The parts of a GPUI `Keystroke` this reads, so the mapping is testable
/// without a window.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pressed<'a> {
    pub key: &'a str,
    pub key_char: Option<&'a str>,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub platform: bool,
}

impl<'a> Pressed<'a> {
    pub fn of(keystroke: &'a gpui_kit::Keystroke) -> Self {
        Self {
            key: &keystroke.key,
            key_char: keystroke.key_char.as_deref(),
            control: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            shift: keystroke.modifiers.shift,
            platform: keystroke.modifiers.platform,
        }
    }
}

/// What one keystroke means to the workbench.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inputs {
    /// The key as typed: what the panel's own bindings and the VT encoder read.
    pub reported: Option<KeyInput>,
    /// On a Mac with Option held, the chord by position (Option+T is `t`, not `†`).
    pub positional: Option<KeyInput>,
    /// The text the keystroke typed, delivered when the pane takes text.
    pub text: Option<String>,
}

pub fn inputs(pressed: Pressed<'_>, platform: Platform) -> Inputs {
    let mut mods = Mods::NONE;
    mods.set(Mods::CTRL, pressed.control);
    mods.set(Mods::ALT, pressed.alt);
    mods.set(Mods::SHIFT, pressed.shift);
    mods.set(
        if platform == Platform::Mac {
            Mods::CMD
        } else {
            Mods::WIN
        },
        pressed.platform,
    );
    let command = pressed.control || pressed.platform;
    let mut single = pressed.key.chars();
    let single = match (single.next(), single.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    };
    let Some(position) = single else {
        // A named key: no text of its own.
        let key = match pressed.key {
            "" | "shift" | "control" | "alt" | "platform" | "function" | "fn" | "capslock" => {
                return Inputs::default();
            }
            "space" => Key::Char(' '),
            "escape" => Key::Esc,
            other => match Key::from_str(other) {
                Ok(Key::Ignored | Key::Unidentified) | Err(_) => return Inputs::default(),
                Ok(key) => key,
            },
        };
        let text = (key == Key::Char(' ') && !command && !pressed.alt).then(|| " ".to_owned());
        return Inputs {
            reported: Some(KeyInput::new(key, mods)),
            positional: None,
            text,
        };
    };
    // The capital a shifted letter is everywhere else, so a panel's capital binding
    // (redo, a chord with Shift) is the one looked up.
    let positional_char = |c: char| {
        if pressed.shift {
            c.to_ascii_uppercase()
        } else {
            c
        }
    };
    let typed = pressed
        .key_char
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    if command {
        return Inputs {
            reported: Some(KeyInput::new(Key::Char(positional_char(position)), mods)),
            positional: None,
            text: None,
        };
    }
    if pressed.alt && platform == Platform::Mac {
        let positional = Some(KeyInput::new(Key::Char(positional_char(position)), mods));
        // Option composed another character (Option+S is ß): that is text, as
        // macOS Terminal types it. Otherwise Option is Meta for the key itself.
        let composed = typed
            .as_deref()
            .filter(|t| !t.eq_ignore_ascii_case(&position.to_string()));
        return match composed {
            Some(text) => Inputs {
                reported: None,
                positional,
                text: Some(text.to_owned()),
            },
            None => Inputs {
                reported: Some(KeyInput::new(Key::Char(position), mods)),
                positional,
                text: None,
            },
        };
    }
    let character = typed
        .as_deref()
        .and_then(|t| {
            let mut chars = t.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        })
        .unwrap_or(position);
    Inputs {
        reported: Some(KeyInput::new(Key::Char(character), mods)),
        positional: None,
        text: if pressed.alt {
            None
        } else {
            Some(typed.unwrap_or_else(|| position.to_string()))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(key: &'static str, key_char: Option<&'static str>) -> Pressed<'static> {
        Pressed {
            key,
            key_char,
            ..Pressed::default()
        }
    }

    #[test]
    fn a_letter_is_its_typed_character_and_its_text() {
        let got = inputs(
            Pressed {
                shift: true,
                ..pressed("a", Some("A"))
            },
            Platform::Mac,
        );
        assert_eq!(got.reported.map(|k| k.key()), Some(Key::Char('A')));
        assert_eq!(got.text.as_deref(), Some("A"));
        assert_eq!(got.positional, None);
    }

    #[test]
    fn a_named_key_types_nothing() {
        for (name, key) in [
            ("enter", Key::Enter),
            ("escape", Key::Esc),
            ("up", Key::Up),
            ("pagedown", Key::PageDown),
            ("backspace", Key::Backspace),
            ("tab", Key::Tab),
            ("f5", Key::F5),
        ] {
            let got = inputs(pressed(name, None), Platform::Mac);
            assert_eq!(got.reported.map(|k| k.key()), Some(key), "{name}");
            assert_eq!(got.text, None, "{name}");
        }
        assert_eq!(
            inputs(pressed("shift", None), Platform::Mac),
            Inputs::default()
        );
        assert_eq!(
            inputs(pressed("space", Some(" ")), Platform::Mac)
                .text
                .as_deref(),
            Some(" ")
        );
    }

    #[test]
    fn a_control_chord_is_the_key_by_position_and_types_nothing() {
        let got = inputs(
            Pressed {
                control: true,
                ..pressed("c", None)
            },
            Platform::Mac,
        );
        let input = got.reported.expect("ctrl-c is an input");
        assert_eq!(input.key(), Key::Char('c'));
        assert!(input.mods().contains(Mods::CTRL));
        assert_eq!(got.text, None);
        let redo = inputs(
            Pressed {
                platform: true,
                shift: true,
                ..pressed("z", None)
            },
            Platform::Mac,
        );
        assert_eq!(redo.reported.map(|k| k.key()), Some(Key::Char('Z')));
    }

    #[test]
    fn option_composing_a_character_types_it_and_keeps_the_positional_chord() {
        let got = inputs(
            Pressed {
                alt: true,
                ..pressed("s", Some("ß"))
            },
            Platform::Mac,
        );
        assert_eq!(got.text.as_deref(), Some("ß"));
        assert_eq!(got.reported, None);
        let chord = got.positional.expect("the positional chord");
        assert_eq!(chord.key(), Key::Char('s'));
        assert!(chord.mods().contains(Mods::ALT));
        // Option on a key that composes nothing is Meta for that key.
        let meta = inputs(
            Pressed {
                alt: true,
                ..pressed("b", Some("b"))
            },
            Platform::Mac,
        );
        assert_eq!(meta.text, None);
        assert_eq!(meta.reported.map(|k| k.key()), Some(Key::Char('b')));
    }
}
