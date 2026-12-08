//! A gamepad as the Dreamcast controller, by SDL's standard gamepad layout, so any pad
//! SDL knows (its mapping database) works; the Xbox Series pad is the usual case.
//!
//! | Gamepad (SDL's names; Xbox labels) | Controller |
//! |---|---|
//! | south, east, west, north (A, B, X, Y) | A, B, X, Y: the same places on both pads |
//! | Start (Menu) | Start |
//! | D-pad | D-pad |
//! | left stick | analog stick: `0x80` centred, `0x00` left or up, `0xFF` right or down; a dead zone of [`DEAD_ZONE`] on each axis |
//! | left and right trigger | left and right trigger, `0x00`-`0xFF` over the trigger's travel |
//!
//! Nothing else is mapped (right stick, bumpers, stick clicks, Back/View, Guide): the
//! Dreamcast controller has no such controls ([`CAPABILITIES`]).
//!
//! The keyboard ([`super::keys`]) drives the same pad: [`combine`] ORs their buttons,
//! takes the further-pressed trigger, and takes the gamepad's stick when it is off centre,
//! else the keyboard's.
//!
//! [`CAPABILITIES`]: accucast_core::maple::controller::CAPABILITIES

use accucast_core::maple::controller::{PadState, button};

/// The module's table, for the menu: the gamepad's controls and the controller's.
pub const MAPPING: [(&str, &str); 6] = [
    ("south, east, west, north (Xbox A, B, X, Y)", "A, B, X, Y"),
    ("Start (Xbox Menu)", "Start"),
    ("D-pad", "D-pad"),
    ("left stick", "analog stick"),
    ("left and right trigger", "left and right trigger"),
    ("anything else", "nothing"),
];

/// Which gamepad drives port A (with the keyboard, always).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice<Id> {
    /// The first one plugged in; when it goes, the next.
    #[default]
    First,
    /// None: the keyboard alone.
    None,
    /// This one, while it is plugged in.
    This(Id),
}

/// The gamepad `choice` opens among those `plugged` (in SDL's order), the one `open` now
/// staying open while it may.
pub fn pick<Id: Copy + PartialEq>(choice: Choice<Id>, plugged: &[Id], open: Option<Id>) -> Option<Id> {
    match choice {
        Choice::None => None,
        Choice::This(id) => plugged.contains(&id).then_some(id),
        Choice::First => open.filter(|o| plugged.contains(o)).or(plugged.first().copied()),
    }
}

/// The gamepad buttons with a place on the Dreamcast controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    South,
    East,
    West,
    North,
    Start,
    DPadUp,
    DPadDown,
    DPadLeft,
    DPadRight,
}

/// The gamepad axes with a place on the Dreamcast controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    LeftX,
    LeftY,
    LeftTrigger,
    RightTrigger,
}

/// The controller's button for each gamepad button.
pub fn button_bit(b: Button) -> u16 {
    match b {
        Button::South => button::A,
        Button::East => button::B,
        Button::West => button::X,
        Button::North => button::Y,
        Button::Start => button::START,
        Button::DPadUp => button::UP,
        Button::DPadDown => button::DOWN,
        Button::DPadLeft => button::LEFT,
        Button::DPadRight => button::RIGHT,
    }
}

/// How far from centre (of 32768) a stick axis reads as centred: about 9%, enough for a
/// worn stick's drift, small enough that the stick's travel is nearly all used.
pub const DEAD_ZONE: i32 = 3000;

/// A stick axis (SDL: -32768 to 32767, negative left or up) as the controller's
/// (`0x80` centred, `0x00` left or up, `0xFF` right or down). Within [`DEAD_ZONE`] it is
/// centred; beyond it the rest of the travel spreads over the whole range, so it moves on
/// from the centre without a jump and reaches both ends.
pub fn stick(v: i16) -> u8 {
    let v = v as i32;
    if v.abs() <= DEAD_ZONE {
        0x80
    } else if v > 0 {
        let span = 32767 - DEAD_ZONE;
        (0x80 + ((v - DEAD_ZONE) * 0x7F + span / 2) / span) as u8
    } else {
        let span = 32768 - DEAD_ZONE;
        (0x80 - ((-v - DEAD_ZONE) * 0x80 + span / 2) / span) as u8
    }
}

/// A trigger (SDL: 0 released to 32767 fully pressed) as the controller's (`0x00` to
/// `0xFF`), over the whole travel.
pub fn trigger(v: i16) -> u8 {
    ((v.max(0) as i32 * 255 + 16383) / 32767) as u8
}

/// What the gamepad holds now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gamepad {
    state: PadState,
}

impl Default for Gamepad {
    fn default() -> Self {
        Self { state: PadState::default() }
    }
}

impl Gamepad {
    pub fn button(&mut self, b: Button, down: bool) {
        let bit = button_bit(b);
        if down {
            self.state.buttons |= bit;
        } else {
            self.state.buttons &= !bit;
        }
    }

    pub fn axis(&mut self, a: Axis, value: i16) {
        match a {
            Axis::LeftX => self.state.joy.0 = stick(value),
            Axis::LeftY => self.state.joy.1 = stick(value),
            Axis::LeftTrigger => self.state.ltrig = trigger(value),
            Axis::RightTrigger => self.state.rtrig = trigger(value),
        }
    }

    /// Everything released and centred (the gamepad unplugged, or the window lost the
    /// focus and with it the gamepad's events).
    pub fn release_all(&mut self) {
        *self = Self::default();
    }

    pub fn state(&self) -> PadState {
        self.state
    }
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

#[cfg(feature = "gui")]
mod sdl {
    use super::{Axis, Button};
    use sdl3::gamepad::{Axis as SdlAxis, Button as SdlButton};

    /// SDL's button, if it has a place on the controller.
    pub fn button(b: SdlButton) -> Option<Button> {
        Some(match b {
            SdlButton::South => Button::South,
            SdlButton::East => Button::East,
            SdlButton::West => Button::West,
            SdlButton::North => Button::North,
            SdlButton::Start => Button::Start,
            SdlButton::DPadUp => Button::DPadUp,
            SdlButton::DPadDown => Button::DPadDown,
            SdlButton::DPadLeft => Button::DPadLeft,
            SdlButton::DPadRight => Button::DPadRight,
            _ => return None,
        })
    }

    /// SDL's axis, if it has a place on the controller.
    pub fn axis(a: SdlAxis) -> Option<Axis> {
        Some(match a {
            SdlAxis::LeftX => Axis::LeftX,
            SdlAxis::LeftY => Axis::LeftY,
            SdlAxis::TriggerLeft => Axis::LeftTrigger,
            SdlAxis::TriggerRight => Axis::RightTrigger,
            _ => return None,
        })
    }

    /// Every button and axis SDL has that the controller does.
    pub const BUTTONS: [SdlButton; 9] = [
        SdlButton::South,
        SdlButton::East,
        SdlButton::West,
        SdlButton::North,
        SdlButton::Start,
        SdlButton::DPadUp,
        SdlButton::DPadDown,
        SdlButton::DPadLeft,
        SdlButton::DPadRight,
    ];
    pub const AXES: [SdlAxis; 4] = [SdlAxis::LeftX, SdlAxis::LeftY, SdlAxis::TriggerLeft, SdlAxis::TriggerRight];

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sdl_controls_with_no_place_are_left_out() {
            for b in [SdlButton::Back, SdlButton::Guide, SdlButton::LeftStick, SdlButton::RightStick, SdlButton::LeftShoulder, SdlButton::RightShoulder, SdlButton::Misc1, SdlButton::Touchpad] {
                assert_eq!(button(b), None, "{b:?}");
            }
            assert!(BUTTONS.iter().all(|&b| button(b).is_some()));
            assert_eq!(button(SdlButton::South), Some(Button::South));
            assert_eq!(axis(SdlAxis::RightX), None);
            assert_eq!(axis(SdlAxis::RightY), None);
            assert!(AXES.iter().all(|&a| axis(a).is_some()));
            assert_eq!(axis(SdlAxis::TriggerRight), Some(Axis::RightTrigger));
        }
    }
}

#[cfg(feature = "gui")]
pub use sdl::{AXES, BUTTONS, axis as from_sdl_axis, button as from_sdl_button};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picking_the_gamepad() {
        // The first, which stays while plugged even when an earlier one appears.
        assert_eq!(pick(Choice::First, &[3, 5], None), Some(3));
        assert_eq!(pick(Choice::First, &[3, 5], Some(5)), Some(5));
        assert_eq!(pick(Choice::First, &[3], Some(5)), Some(3));
        assert_eq!(pick::<u32>(Choice::First, &[], Some(5)), None);
        assert_eq!(pick(Choice::None, &[3, 5], Some(3)), None);
        assert_eq!(pick(Choice::This(5), &[3, 5], Some(3)), Some(5));
        // Chosen and unplugged: none, not another.
        assert_eq!(pick(Choice::This(7), &[3, 5], Some(7)), None);
    }

    #[test]
    fn stick_scaling() {
        assert_eq!(stick(0), 0x80);
        assert_eq!(stick(DEAD_ZONE as i16), 0x80);
        assert_eq!(stick(-DEAD_ZONE as i16), 0x80);
        // Just past the dead zone: next to the centre, no jump.
        assert!((0x80..=0x81).contains(&stick(DEAD_ZONE as i16 + 1)));
        assert!((0x7F..=0x80).contains(&stick(-DEAD_ZONE as i16 - 1)));
        assert_eq!(stick(32767), 0xFF);
        assert_eq!(stick(-32768), 0x00);
        assert_eq!(stick(-32767), 0x00);
        // Halfway along the travel beyond the dead zone: halfway along each side.
        let half = DEAD_ZONE + (32767 - DEAD_ZONE) / 2;
        assert!((0xBF..=0xC0).contains(&stick(half as i16)), "{}", stick(half as i16));
        assert_eq!(stick(-half as i16), 0x80 - 0x40);
        // Never decreasing over the whole range.
        let mut last = 0;
        for v in (-32768..=32767).step_by(7) {
            let s = stick(v as i16);
            assert!(s >= last, "{v}");
            last = s;
        }
    }

    #[test]
    fn trigger_scaling() {
        assert_eq!(trigger(0), 0);
        assert_eq!(trigger(32767), 255);
        assert_eq!(trigger(16384), 128);
        assert_eq!(trigger(64), 0);
        assert_eq!(trigger(65), 1);
        // Some drivers report a little below zero at rest.
        assert_eq!(trigger(-5), 0);
    }

    #[test]
    fn button_table() {
        let all = [
            (Button::South, button::A),
            (Button::East, button::B),
            (Button::West, button::X),
            (Button::North, button::Y),
            (Button::Start, button::START),
            (Button::DPadUp, button::UP),
            (Button::DPadDown, button::DOWN),
            (Button::DPadLeft, button::LEFT),
            (Button::DPadRight, button::RIGHT),
        ];
        let mut seen = 0;
        for (b, bit) in all {
            assert_eq!(button_bit(b), bit, "{b:?}");
            assert_eq!(seen & bit, 0);
            seen |= bit;
        }
        // Only buttons the controller reports: CAPABILITIES' button half, which the
        // record holds byte-swapped (Maple's word order).
        let caps = ((accucast_core::maple::controller::CAPABILITIES >> 16) as u16).swap_bytes();
        assert_eq!(seen, caps);
    }

    #[test]
    fn gamepad_state_and_unplugging() {
        let mut g = Gamepad::default();
        g.button(Button::South, true);
        g.button(Button::Start, true);
        g.axis(Axis::LeftX, -32768);
        g.axis(Axis::LeftY, 32767);
        g.axis(Axis::RightTrigger, 32767);
        g.axis(Axis::LeftTrigger, 16384);
        let s = g.state();
        assert_eq!(s.buttons, button::A | button::START);
        assert_eq!((s.joy, s.joy2), ((0x00, 0xFF), (0x80, 0x80)));
        assert_eq!((s.ltrig, s.rtrig), (128, 255));
        g.button(Button::South, false);
        assert_eq!(g.state().buttons, button::START);
        // Unplugged: neutral again, and the keyboard's input alone is left.
        g.release_all();
        assert_eq!(g.state(), PadState::default());
        let keys = PadState { buttons: button::B, ltrig: 0xFF, joy: (0xFF, 0x80), ..Default::default() };
        assert_eq!(combine(keys, g.state()), keys);
    }

    #[test]
    fn keyboard_and_gamepad_together() {
        let keys = PadState { buttons: button::A | button::LEFT, ltrig: 0xFF, joy: (0x00, 0x80), ..Default::default() };
        let mut g = Gamepad::default();
        g.button(Button::North, true);
        g.button(Button::DPadRight, true);
        g.axis(Axis::LeftTrigger, 8192);
        g.axis(Axis::RightTrigger, 8192);
        let s = combine(keys, g.state());
        // Buttons from both; left and right from the two at once are neither.
        assert_eq!(s.buttons, button::A | button::Y);
        assert_eq!((s.ltrig, s.rtrig), (0xFF, 64));
        // The gamepad's stick centred: the keyboard's.
        assert_eq!(s.joy, (0x00, 0x80));
        g.axis(Axis::LeftY, -32768);
        assert_eq!(combine(keys, g.state()).joy, (0x80, 0x00));
        assert_eq!(combine(PadState::default(), PadState::default()), PadState::default());
    }
}
