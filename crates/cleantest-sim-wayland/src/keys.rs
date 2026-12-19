//! The kernel's names of keys, and which of them modify the others.

use serde::{Deserialize, Deserializer, de::Error as _};

/// A key by the kernel's name for it (`KEY_RIGHT`, from `input-event-codes.h`): a place on the
/// keyboard, not a letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyName(pub u16);

/// The runs of names whose codes follow each other.
const RUNS: [(u16, &str); 8] = [
    (
        1,
        "ESC 1 2 3 4 5 6 7 8 9 0 MINUS EQUAL BACKSPACE TAB Q W E R T Y U I O P LEFTBRACE RIGHTBRACE ENTER LEFTCTRL A S D F G H J K L SEMICOLON APOSTROPHE GRAVE \
         LEFTSHIFT BACKSLASH Z X C V B N M COMMA DOT SLASH RIGHTSHIFT KPASTERISK LEFTALT SPACE CAPSLOCK F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 NUMLOCK SCROLLLOCK",
    ),
    (71, "KP7 KP8 KP9 KPMINUS KP4 KP5 KP6 KPPLUS KP1 KP2 KP3 KP0 KPDOT"),
    (86, "102ND F11 F12"),
    (96, "KPENTER RIGHTCTRL KPSLASH SYSRQ RIGHTALT"),
    (102, "HOME UP PAGEUP LEFT RIGHT END DOWN PAGEDOWN INSERT DELETE"),
    (119, "PAUSE"),
    (125, "LEFTMETA RIGHTMETA COMPOSE"),
    (139, "MENU"),
];

impl KeyName {
    /// The key of that name.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let name = name.strip_prefix("KEY_")?;
        RUNS.iter().find_map(|(first, names)| {
            let at = names.split(' ').position(|n| n == name)?;
            Some(Self(first + u16::try_from(at).ok()?))
        })
    }

    /// The bits it sets while it is down, and those it turns on and off, as xkb orders them:
    /// Shift, Lock, Control, Mod1 (Alt), and Mod4 (the logo).
    pub(crate) const fn modifies(self) -> (u32, u32) {
        match self.0 {
            42 | 54 => (1, 0),
            58 => (0, 1 << 1),
            29 | 97 => (1 << 2, 0),
            56 => (1 << 3, 0),
            125 | 126 => (1 << 6, 0),
            _ => (0, 0),
        }
    }
}

impl<'de> Deserialize<'de> for KeyName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        Self::named(&name).ok_or_else(|| D::Error::custom(format!("`{name}` is no key's name, as `KEY_RIGHT` is")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_the_kernels_code() {
        let known = [
            ("ESC", 1),
            ("A", 30),
            ("SPACE", 57),
            ("F10", 68),
            ("KPDOT", 83),
            ("F12", 88),
            ("RIGHTALT", 100),
            ("RIGHT", 106),
            ("PAGEDOWN", 109),
            ("DELETE", 111),
            ("LEFTMETA", 125),
            ("MENU", 139),
        ];
        for (name, code) in known {
            assert_eq!(KeyName::named(&format!("KEY_{name}")), Some(KeyName(code)), "{name}");
        }
        assert_eq!(KeyName::named("RIGHT"), None, "the whole name");
    }
}
