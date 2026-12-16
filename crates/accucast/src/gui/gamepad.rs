//! A gamepad as the Dreamcast controller, by SDL's standard gamepad layout, so any pad
//! SDL knows (its mapping database) works; the Xbox Series pad is the usual case.
//!
//! Which of its buttons and axes works which control is its model's mapping
//! ([`super::bind::PadMap`], which the Mapping window edits). By default: south, east,
//! west and north (Xbox A, B, X, Y) are A, B, X, Y, the same places on both pads; Start
//! is Start; the D-pad the D-pad; the left stick the analog stick; the triggers the
//! triggers. Nothing else is mapped until the player maps it: the Dreamcast controller
//! has no other controls ([`CAPABILITIES`]).
//!
//! The keyboard ([`super::keys`]) drives the same pad: [`combine`] ORs their buttons,
//! takes the further-pressed trigger, and takes the gamepad's stick when it is off centre,
//! else the keyboard's.
//!
//! [`CAPABILITIES`]: accucast_core::maple::controller::CAPABILITIES

use super::bind::RawPad;
use accucast_core::maple::controller::{PadState, button};
use sdl3::gamepad::{Axis, Button};

/// SDL's gamepad buttons and axes, each at its own number ([`super::bind::BUTTONS`]).
pub const BUTTONS: [Button; 26] = [
    Button::South,
    Button::East,
    Button::West,
    Button::North,
    Button::Back,
    Button::Guide,
    Button::Start,
    Button::LeftStick,
    Button::RightStick,
    Button::LeftShoulder,
    Button::RightShoulder,
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
    Button::Misc1,
    Button::RightPaddle1,
    Button::LeftPaddle1,
    Button::RightPaddle2,
    Button::LeftPaddle2,
    Button::Touchpad,
    Button::Misc2,
    Button::Misc3,
    Button::Misc4,
    Button::Misc5,
    Button::Misc6,
];
pub const AXES: [Axis; 6] = [Axis::LeftX, Axis::LeftY, Axis::RightX, Axis::RightY, Axis::TriggerLeft, Axis::TriggerRight];

/// Everything `pad` holds now (after opening it, a remapping by SDL, or the window getting
/// the focus back).
pub fn read(pad: &sdl3::gamepad::Gamepad) -> RawPad {
    let mut raw = RawPad::default();
    for b in BUTTONS {
        raw.button(b as i32 as u8, pad.button(b));
    }
    for a in AXES {
        raw.axis(a as i32 as u8, pad.axis(a));
    }
    raw
}

/// The pad's state from the keyboard's and the gamepad's: buttons from either, each
/// trigger as far as either presses it, the stick from the gamepad when it is off centre
/// on either axis, else from the keyboard.
pub fn combine(keys: PadState, pad: PadState) -> PadState {
    let centred = (0x80, 0x80);
    let mut s = PadState {
        buttons: keys.buttons | pad.buttons,
        rtrig: keys.rtrig.max(pad.rtrig),
        ltrig: keys.ltrig.max(pad.ltrig),
        joy: if pad.joy != centred { pad.joy } else { keys.joy },
        joy2: keys.joy2,
    };
    // Opposite directions from the two at once are neither, as for the keyboard alone.
    for pair in [button::UP | button::DOWN, button::LEFT | button::RIGHT] {
        if s.buttons & pair == pair {
            s.buttons &= !pair;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::bind::{self, PadMap};

    /// SDL's numbers are the mapping tables' places.
    #[test]
    fn sdls_numbers() {
        assert!(BUTTONS.iter().enumerate().all(|(i, &b)| b as i32 == i as i32));
        assert!(AXES.iter().enumerate().all(|(i, &a)| a as i32 == i as i32));
        assert_eq!((BUTTONS.len(), AXES.len()), (bind::BUTTONS.len(), bind::AXES.len()));
        assert_eq!((Button::Start as i32 as u8, Button::DPadLeft as i32 as u8, Axis::TriggerRight as i32 as u8), (bind::sdl::START, bind::sdl::DPAD_LEFT, bind::sdl::RIGHT_TRIGGER));
    }

    #[test]
    fn keyboard_and_gamepad_together() {
        let keys = PadState { buttons: button::A | button::LEFT, ltrig: 0xFF, joy: (0x00, 0x80), ..Default::default() };
        let map = PadMap::default();
        let mut g = RawPad::default();
        g.button(Button::North as i32 as u8, true);
        g.button(Button::DPadRight as i32 as u8, true);
        g.axis(Axis::TriggerLeft as i32 as u8, 8192);
        g.axis(Axis::TriggerRight as i32 as u8, 8192);
        let s = combine(keys, map.state(&g));
        // Buttons from both; left and right from the two at once are neither.
        assert_eq!(s.buttons, button::A | button::Y);
        assert_eq!((s.ltrig, s.rtrig), (0xFF, 64));
        // The gamepad's stick centred: the keyboard's.
        assert_eq!(s.joy, (0x00, 0x80));
        g.axis(Axis::LeftY as i32 as u8, -32768);
        assert_eq!(combine(keys, map.state(&g)).joy, (0x80, 0x00));
        // Nothing from the gamepad: the keyboard's alone.
        assert_eq!(combine(keys, PadState::default()), keys);
        assert_eq!(combine(PadState::default(), PadState::default()), PadState::default());
    }
}
