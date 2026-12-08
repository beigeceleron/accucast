//! The keyboard as a Dreamcast controller, with a fixed mapping (a configurable one is
//! for later).
//!
//! Keys are SDL scancodes, which are USB HID keyboard usages: a key's place on the
//! keyboard, whatever its layout prints on it.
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

use accucast_core::maple::controller::{PadState, button};

/// What a key does to the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Button(u16),
    LTrig,
    RTrig,
    /// Stick axis (0 for X, 1 for Y) and direction.
    Stick(usize, i8),
}

/// The keys mapped, by USB HID usage (`SDL_Scancode`), with the key's name on a US
/// keyboard and what it does, for the menu's list.
const MAP: [(u32, Role, &str, &str); 15] = [
    (82, Role::Button(button::UP), "Up", "D-pad up"),
    (81, Role::Button(button::DOWN), "Down", "D-pad down"),
    (80, Role::Button(button::LEFT), "Left", "D-pad left"),
    (79, Role::Button(button::RIGHT), "Right", "D-pad right"),
    (29, Role::Button(button::A), "Z", "A"),
    (27, Role::Button(button::B), "X", "B"),
    (4, Role::Button(button::X), "A", "X"),
    (22, Role::Button(button::Y), "S", "Y"),
    (40, Role::Button(button::START), "Return", "Start"),
    (20, Role::LTrig, "Q", "left trigger"),
    (26, Role::RTrig, "W", "right trigger"),
    (12, Role::Stick(1, -1), "I", "analog stick up"),
    (14, Role::Stick(1, 1), "K", "analog stick down"),
    (13, Role::Stick(0, -1), "J", "analog stick left"),
    (15, Role::Stick(0, 1), "L", "analog stick right"),
];

/// Each mapped key's name (by its place on a US keyboard) and what it does on the pad.
pub fn mapping() -> impl Iterator<Item = (&'static str, &'static str)> {
    MAP.iter().map(|&(_, _, key, does)| (key, does))
}

/// The mapped keys held now.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    held: u16,
}

impl Keys {
    /// A key went down or up. True if it is one of the pad's keys.
    pub fn key(&mut self, scancode: u32, down: bool) -> bool {
        let Some(i) = MAP.iter().position(|&(k, ..)| k == scancode) else { return false };
        if down {
            self.held |= 1 << i;
        } else {
            self.held &= !(1 << i);
        }
        true
    }

    /// Everything released (the window lost the keyboard).
    pub fn release_all(&mut self) {
        self.held = 0;
    }

    /// The pad's state for the keys held.
    pub fn state(&self) -> PadState {
        let mut s = PadState::default();
        let mut stick = [0i8; 2];
        for (i, &(_, role, ..)) in MAP.iter().enumerate() {
            if self.held & 1 << i == 0 {
                continue;
            }
            match role {
                Role::Button(b) => s.buttons |= b,
                Role::LTrig => s.ltrig = 0xFF,
                Role::RTrig => s.rtrig = 0xFF,
                Role::Stick(axis, d) => stick[axis] += d,
            }
        }
        let axis = |d: i8| match d {
            ..0 => 0x00,
            0 => 0x80,
            _ => 0xFF,
        };
        s.joy = (axis(stick[0]), axis(stick[1]));
        // Both ways of an axis at once is neither.
        if s.buttons & (button::UP | button::DOWN) == button::UP | button::DOWN {
            s.buttons &= !(button::UP | button::DOWN);
        }
        if s.buttons & (button::LEFT | button::RIGHT) == button::LEFT | button::RIGHT {
            s.buttons &= !(button::LEFT | button::RIGHT);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_drive_the_pad() {
        let mut k = Keys::default();
        assert_eq!(k.state(), PadState::default());
        assert!(k.key(29, true)); // Z: A
        assert!(k.key(40, true)); // Return: Start
        assert!(k.key(20, true)); // Q: left trigger
        assert!(k.key(13, true)); // J: stick left
        assert!(!k.key(5, true)); // B: not mapped
        let s = k.state();
        assert_eq!(s.buttons, button::A | button::START);
        assert_eq!((s.ltrig, s.rtrig), (0xFF, 0));
        assert_eq!(s.joy, (0x00, 0x80));
        assert_eq!(s.joy2, (0x80, 0x80));
        k.key(29, false);
        k.key(15, true); // L with J: the stick centres
        let s = k.state();
        assert_eq!(s.buttons, button::START);
        assert_eq!(s.joy, (0x80, 0x80));
        k.key(80, true);
        k.key(79, true); // left and right: neither
        k.key(82, true);
        assert_eq!(k.state().buttons, button::START | button::UP);
        k.release_all();
        assert_eq!(k.state(), PadState::default());
        // A key released that was never pressed changes nothing.
        k.key(82, false);
        assert_eq!(k.state(), PadState::default());
    }
}
