//! The keyboard as a Dreamcast controller: the keys held, and their names.
//!
//! Keys are SDL scancodes, which are USB HID keyboard usages: a key's place on the
//! keyboard, whatever its layout prints on it. Which key works which control is the
//! keyboard's mapping ([`KeyMap`], which the Mapping window edits); by default:
//!
//! | Keys | Controller |
//! |---|---|
//! | arrows | D-pad |
//! | Z, X, A, S | A, B, X, Y |
//! | Return | Start |
//! | Q, W | left and right trigger (fully pressed) |
//! | I, J, K, L | analog stick up, left, down, right (fully over) |
//!
//! The pad's state is worked out from the keys held, so opposite keys held together
//! cancel and nothing sticks when the order of events is odd.
//!
//! A gamepad drives the same pad alongside the keyboard ([`super::gamepad`], which says
//! how the two combine).

use super::bind::KeyMap;
use accucast_core::maple::controller::PadState;

/// Scancodes there are bits for: SDL's are below 512.
const CODES: usize = 512;

/// The keys held now, mapped or not (a key bound while it is held works at once).
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    held: [u64; CODES / 64],
}

impl Keys {
    /// A key went down or up.
    pub fn key(&mut self, scancode: u32, down: bool) {
        let Some(word) = self.held.get_mut(scancode as usize / 64) else { return };
        let bit = 1 << (scancode % 64);
        *word = *word & !bit | if down { bit } else { 0 };
    }

    fn held(&self, scancode: u32) -> bool {
        self.held.get(scancode as usize / 64).is_some_and(|w| w & 1 << (scancode % 64) != 0)
    }

    /// Everything released (the window lost the keyboard).
    pub fn release_all(&mut self) {
        *self = Self::default();
    }

    /// The pad's state for the keys held, by `map`.
    pub fn state(&self, map: &KeyMap) -> PadState {
        map.state(|k| self.held(k))
    }
}

/// What a key is called, for the window and the settings file: SDL's name for its place
/// on a US keyboard (`Z`, `Return`, `Left`), or its number (`#231`) if SDL has none.
pub fn name(scancode: u32) -> String {
    match sdl3::keyboard::Scancode::from_i32(scancode as i32).map(|s| s.name()) {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => format!("#{scancode}"),
    }
}

/// The key called `name` ([`name`]).
pub fn from_name(name: &str) -> Option<u32> {
    match name.strip_prefix('#') {
        Some(n) => n.parse().ok().filter(|&n| (n as usize) < CODES),
        None => sdl3::keyboard::Scancode::from_name(name).map(|s| s as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use accucast_core::maple::controller::button;

    #[test]
    fn keys_drive_the_pad() {
        let map = KeyMap::default();
        let mut k = Keys::default();
        assert_eq!(k.state(&map), PadState::default());
        k.key(29, true); // Z: A
        k.key(40, true); // Return: Start
        k.key(20, true); // Q: left trigger
        k.key(13, true); // J: stick left
        k.key(5, true); // B: not mapped
        let s = k.state(&map);
        assert_eq!(s.buttons, button::A | button::START);
        assert_eq!((s.ltrig, s.rtrig), (0xFF, 0));
        assert_eq!(s.joy, (0x00, 0x80));
        assert_eq!(s.joy2, (0x80, 0x80));
        k.key(29, false);
        k.key(15, true); // L with J: the stick centres
        let s = k.state(&map);
        assert_eq!(s.buttons, button::START);
        assert_eq!(s.joy, (0x80, 0x80));
        k.key(80, true);
        k.key(79, true); // left and right: neither
        k.key(82, true);
        assert_eq!(k.state(&map).buttons, button::START | button::UP);
        // A key bound while it is held works at once.
        let mut other = map;
        other.bind(crate::gui::bind::Control::B, 5);
        assert_eq!(k.state(&other).buttons, button::START | button::UP | button::B);
        k.release_all();
        assert_eq!(k.state(&map), PadState::default());
        // A key released that was never pressed, and one beyond SDL's, change nothing.
        k.key(82, false);
        k.key(9999, true);
        assert_eq!(k.state(&map), PadState::default());
    }

    /// Every default key has a name that reads back, as do keys SDL has no name for.
    #[test]
    fn keys_have_names() {
        for key in KeyMap::default().0.into_iter().flatten() {
            assert_eq!(from_name(&name(key)), Some(key), "{key}: {:?}", name(key));
        }
        assert_eq!((name(29), name(40), name(80)), ("Z".into(), "Return".into(), "Left".into()));
        assert_eq!((name(500), from_name("#500"), from_name("#9999"), from_name("no such key")), ("#500".into(), Some(500), None, None));
    }
}
