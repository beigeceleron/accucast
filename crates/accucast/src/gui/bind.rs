//! Which key, gamepad button or axis works each of the Dreamcast controller's controls:
//! the mappings the Mapping window edits and `settings.toml` keeps.
//!
//! There is one mapping for the keyboard ([`KeyMap`]) and one for each model of gamepad
//! ([`PadMap`], by SDL's GUID: two gamepads of a model share theirs, another model keeps
//! its own). A control has one input at most, and an input one control: binding an input
//! that another control has moves it ([`KeyMap::bind`], [`PadMap::bind`]).
//!
//! What is held becomes the pad's state in one way for both ([`state`]): each control is
//! pressed by some amount, 0 to 32767 (a key or a button all the way, an axis as far as
//! it is pushed in its direction). A button of the controller is down from half way. The
//! triggers take the amount. Each of the stick's axes is the amount one way less the
//! amount the other, through the dead zone ([`stick`]): a stick mapped to the stick is
//! what it was before there were mappings, to the unit.
//!
//! Gamepad inputs are SDL's standard gamepad layout (its mapping database turns each
//! gamepad's own buttons into it), named by SDL's numbers for them: see [`BUTTONS`] and
//! [`AXES`].

use accucast_core::maple::controller::{PadState, button};
use crate::settings::{GamepadSettings, Host};
use std::collections::BTreeMap;

/// The Dreamcast controller's controls, as the Mapping window lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    A,
    B,
    X,
    Y,
    Start,
    Up,
    Down,
    Left,
    Right,
    StickUp,
    StickDown,
    StickLeft,
    StickRight,
    LTrig,
    RTrig,
}

/// How many controls there are.
pub const CONTROLS: usize = 15;

impl Control {
    pub const ALL: [Control; CONTROLS] = [
        Control::A,
        Control::B,
        Control::X,
        Control::Y,
        Control::Start,
        Control::Up,
        Control::Down,
        Control::Left,
        Control::Right,
        Control::StickUp,
        Control::StickDown,
        Control::StickLeft,
        Control::StickRight,
        Control::LTrig,
        Control::RTrig,
    ];

    /// What the window calls it, and what the settings file does.
    const NAMES: [(fn() -> &'static str, &'static str); CONTROLS] = [
        (|| tr!("controls.a"), "a"),
        (|| tr!("controls.b"), "b"),
        (|| tr!("controls.x"), "x"),
        (|| tr!("controls.y"), "y"),
        (|| tr!("controls.start"), "start"),
        (|| tr!("controls.dpad_up"), "dpad_up"),
        (|| tr!("controls.dpad_down"), "dpad_down"),
        (|| tr!("controls.dpad_left"), "dpad_left"),
        (|| tr!("controls.dpad_right"), "dpad_right"),
        (|| tr!("controls.stick_up"), "stick_up"),
        (|| tr!("controls.stick_down"), "stick_down"),
        (|| tr!("controls.stick_left"), "stick_left"),
        (|| tr!("controls.stick_right"), "stick_right"),
        (|| tr!("controls.left_trigger"), "left_trigger"),
        (|| tr!("controls.right_trigger"), "right_trigger"),
    ];

    pub fn label(self) -> &'static str {
        (Self::NAMES[self as usize].0)()
    }

    /// Its name in the settings file.
    pub fn key(self) -> &'static str {
        Self::NAMES[self as usize].1
    }

    /// The control after this one, for binding them all in order.
    pub fn next(self) -> Option<Control> {
        Self::ALL.get(self as usize + 1).copied()
    }
}

/// SDL's gamepad buttons, by its numbers for them: the settings file's name and the
/// window's (with the Xbox pad's label where it has another).
pub const BUTTONS: [(&str, fn() -> &'static str); 26] = [
    ("south", || tr!("buttons.south")),
    ("east", || tr!("buttons.east")),
    ("west", || tr!("buttons.west")),
    ("north", || tr!("buttons.north")),
    ("back", || tr!("buttons.back")),
    ("guide", || tr!("buttons.guide")),
    ("start", || tr!("buttons.start")),
    ("left_stick", || tr!("buttons.left_stick")),
    ("right_stick", || tr!("buttons.right_stick")),
    ("left_shoulder", || tr!("buttons.left_shoulder")),
    ("right_shoulder", || tr!("buttons.right_shoulder")),
    ("dpad_up", || tr!("buttons.dpad_up")),
    ("dpad_down", || tr!("buttons.dpad_down")),
    ("dpad_left", || tr!("buttons.dpad_left")),
    ("dpad_right", || tr!("buttons.dpad_right")),
    ("misc1", || tr!("buttons.misc1")),
    ("right_paddle1", || tr!("buttons.right_paddle1")),
    ("left_paddle1", || tr!("buttons.left_paddle1")),
    ("right_paddle2", || tr!("buttons.right_paddle2")),
    ("left_paddle2", || tr!("buttons.left_paddle2")),
    ("touchpad", || tr!("buttons.touchpad")),
    ("misc2", || tr!("buttons.misc2")),
    ("misc3", || tr!("buttons.misc3")),
    ("misc4", || tr!("buttons.misc4")),
    ("misc5", || tr!("buttons.misc5")),
    ("misc6", || tr!("buttons.misc6")),
];

/// SDL's gamepad axes, by its numbers: the settings file's name, and the window's for the
/// negative way and the positive (a trigger has only the positive).
pub const AXES: [(&str, fn() -> &'static str, fn() -> &'static str); 6] = [
    ("left_x", || tr!("axes.left_x_minus"), || tr!("axes.left_x_plus")),
    ("left_y", || tr!("axes.left_y_minus"), || tr!("axes.left_y_plus")),
    ("right_x", || tr!("axes.right_x_minus"), || tr!("axes.right_x_plus")),
    ("right_y", || tr!("axes.right_y_minus"), || tr!("axes.right_y_plus")),
    ("left_trigger", || tr!("axes.left_trigger_minus"), || tr!("axes.left_trigger_plus")),
    ("right_trigger", || tr!("axes.right_trigger_minus"), || tr!("axes.right_trigger_plus")),
];

/// SDL's numbers used by name here.
pub mod sdl {
    pub const SOUTH: u8 = 0;
    pub const EAST: u8 = 1;
    pub const WEST: u8 = 2;
    pub const NORTH: u8 = 3;
    pub const START: u8 = 6;
    pub const DPAD_UP: u8 = 11;
    pub const DPAD_DOWN: u8 = 12;
    pub const DPAD_LEFT: u8 = 13;
    pub const DPAD_RIGHT: u8 = 14;
    pub const LEFT_X: u8 = 0;
    pub const LEFT_Y: u8 = 1;
    pub const LEFT_TRIGGER: u8 = 4;
    pub const RIGHT_TRIGGER: u8 = 5;
}

/// A gamepad's input: a button, or an axis pushed one way (`true`: positive, which is
/// right, down, or a trigger pressed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadInput {
    Button(u8),
    Axis(u8, bool),
}

impl PadInput {
    /// As the settings file has it: `button:south`, `axis:left_x-`.
    pub fn text(self) -> String {
        match self {
            PadInput::Button(b) => format!("button:{}", BUTTONS.get(b as usize).map_or("?", |n| n.0)),
            PadInput::Axis(a, positive) => format!("axis:{}{}", AXES.get(a as usize).map_or("?", |n| n.0), if positive { '+' } else { '-' }),
        }
    }

    pub fn from_text(s: &str) -> Option<PadInput> {
        if let Some(b) = s.strip_prefix("button:") {
            return BUTTONS.iter().position(|n| n.0 == b).map(|i| PadInput::Button(i as u8));
        }
        let a = s.strip_prefix("axis:")?;
        let (name, positive) = (a.strip_suffix(['+', '-'])?, a.ends_with('+'));
        AXES.iter().position(|n| n.0 == name).map(|i| PadInput::Axis(i as u8, positive))
    }

    /// What the window calls it.
    pub fn label(self) -> &'static str {
        match self {
            PadInput::Button(b) => BUTTONS.get(b as usize).map_or("?", |n| (n.1)()),
            PadInput::Axis(a, positive) => AXES.get(a as usize).map_or("?", |n| if positive { (n.2)() } else { (n.1)() }),
        }
    }
}

/// What a gamepad holds: its buttons down (bit `n`: SDL's button `n`) and its axes
/// (SDL's: -32768 to 32767 for a stick, 0 to 32767 for a trigger).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawPad {
    pub buttons: u32,
    pub axes: [i16; 6],
}

impl RawPad {
    pub fn button(&mut self, b: u8, down: bool) {
        if b < 32 {
            self.buttons = self.buttons & !(1 << b) | (down as u32) << b;
        }
    }

    pub fn axis(&mut self, a: u8, v: i16) {
        if let Some(x) = self.axes.get_mut(a as usize) {
            *x = v;
        }
    }

    /// How far `i` is pressed, 0 to 32767 (32768 for a stick hard over the negative way).
    fn amount(&self, i: PadInput) -> i32 {
        match i {
            PadInput::Button(b) => {
                if b < 32 && self.buttons & 1 << b != 0 {
                    FULL
                } else {
                    0
                }
            }
            PadInput::Axis(a, positive) => {
                let v = self.axes.get(a as usize).copied().unwrap_or(0) as i32;
                if positive { v.max(0) } else { (-v).max(0) }
            }
        }
    }
}

/// A key or button all the way down.
const FULL: i32 = 32767;

/// How far from centre (of 32768) a stick axis reads as centred unless a mapping says
/// otherwise: about 9%, enough for a worn stick's drift, small enough that the stick's
/// travel is nearly all used.
pub const DEAD_ZONE: i32 = 3000;

/// The largest dead zone a mapping can have: half the travel.
pub const MAX_DEAD_ZONE: i32 = 16000;

/// A stick axis (-32768 to 32767, negative left or up) as the controller's (`0x80`
/// centred, `0x00` left or up, `0xFF` right or down). Within `dead_zone` it is centred;
/// beyond it the rest of the travel spreads over the whole range, so it moves on from the
/// centre without a jump and reaches both ends.
pub fn stick(v: i32, dead_zone: i32) -> u8 {
    let v = v.clamp(-32768, 32767);
    if v.abs() <= dead_zone {
        0x80
    } else if v > 0 {
        let span = 32767 - dead_zone;
        (0x80 + ((v - dead_zone) * 0x7F + span / 2) / span) as u8
    } else {
        let span = 32768 - dead_zone;
        (0x80 - ((-v - dead_zone) * 0x80 + span / 2) / span) as u8
    }
}

/// A trigger (0 released to 32767 fully pressed) as the controller's (`0x00` to `0xFF`),
/// over the whole travel.
pub fn trigger(v: i32) -> u8 {
    ((v.clamp(0, 32767) * 255 + 16383) / 32767) as u8
}

/// The pad's state from how far each control is pressed (`amount`, 0 to 32767).
pub fn state(amount: impl Fn(Control) -> i32, dead_zone: i32) -> PadState {
    let mut s = PadState::default();
    let buttons = [
        (Control::A, button::A),
        (Control::B, button::B),
        (Control::X, button::X),
        (Control::Y, button::Y),
        (Control::Start, button::START),
        (Control::Up, button::UP),
        (Control::Down, button::DOWN),
        (Control::Left, button::LEFT),
        (Control::Right, button::RIGHT),
    ];
    for (c, bit) in buttons {
        if amount(c) > FULL / 2 {
            s.buttons |= bit;
        }
    }
    // Both ways of the D-pad at once is neither.
    for pair in [button::UP | button::DOWN, button::LEFT | button::RIGHT] {
        if s.buttons & pair == pair {
            s.buttons &= !pair;
        }
    }
    s.joy = (stick(amount(Control::StickRight) - amount(Control::StickLeft), dead_zone), stick(amount(Control::StickDown) - amount(Control::StickUp), dead_zone));
    s.ltrig = trigger(amount(Control::LTrig));
    s.rtrig = trigger(amount(Control::RTrig));
    s
}

/// Put `input` on `c` in `map`, off whichever control had it, which is returned.
fn bind<T: Copy + PartialEq>(map: &mut [Option<T>; CONTROLS], c: Control, input: T) -> Option<Control> {
    let from = Control::ALL.into_iter().find(|&o| o != c && map[o as usize] == Some(input));
    if let Some(o) = from {
        map[o as usize] = None;
    }
    map[c as usize] = Some(input);
    from
}

/// The keyboard's mapping: each control's key, by USB HID usage (`SDL_Scancode`: a key's
/// place on the keyboard, whatever its layout prints on it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyMap(pub [Option<u32>; CONTROLS]);

impl Default for KeyMap {
    /// Z, X, A, S for A, B, X, Y; Return for Start; the arrows for the D-pad; I, K, J, L
    /// for the stick; Q and W for the triggers.
    fn default() -> Self {
        KeyMap([29, 27, 4, 22, 40, 82, 81, 80, 79, 12, 14, 13, 15, 20, 26].map(Some))
    }
}

impl KeyMap {
    /// `key` works `c` from now on, and not the control it worked, which is returned.
    pub fn bind(&mut self, c: Control, key: u32) -> Option<Control> {
        bind(&mut self.0, c, key)
    }

    /// The pad's state with the keys `held` says are down: each all the way, so the stick
    /// is hard over and a trigger fully pressed.
    pub fn state(&self, held: impl Fn(u32) -> bool) -> PadState {
        state(|c| if self.0[c as usize].is_some_and(&held) { FULL } else { 0 }, 0)
    }
}

/// A model of gamepad's mapping: each control's input, and the stick's dead zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadMap {
    pub map: [Option<PadInput>; CONTROLS],
    pub dead_zone: i32,
}

impl Default for PadMap {
    /// The gamepad's buttons in the same places as the controller's, its Start, D-pad,
    /// left stick and triggers.
    fn default() -> Self {
        use PadInput::{Axis, Button};
        use sdl::*;
        let map = [
            Button(SOUTH),
            Button(EAST),
            Button(WEST),
            Button(NORTH),
            Button(START),
            Button(DPAD_UP),
            Button(DPAD_DOWN),
            Button(DPAD_LEFT),
            Button(DPAD_RIGHT),
            Axis(LEFT_Y, false),
            Axis(LEFT_Y, true),
            Axis(LEFT_X, false),
            Axis(LEFT_X, true),
            Axis(LEFT_TRIGGER, true),
            Axis(RIGHT_TRIGGER, true),
        ];
        PadMap { map: map.map(Some), dead_zone: DEAD_ZONE }
    }
}

impl PadMap {
    /// `input` works `c` from now on, and not the control it worked, which is returned.
    pub fn bind(&mut self, c: Control, input: PadInput) -> Option<Control> {
        bind(&mut self.map, c, input)
    }

    /// The pad's state with the gamepad holding `raw`.
    pub fn state(&self, raw: &RawPad) -> PadState {
        state(|c| self.map[c as usize].map_or(0, |i| raw.amount(i)), self.dead_zone)
    }
}

/// Every mapping: the keyboard's, and each model of gamepad's that is not the default,
/// by its GUID, with what the gamepad calls itself (for the settings file's reader).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Maps {
    pub keyboard: KeyMap,
    pub pads: BTreeMap<String, (PadMap, String)>,
}

impl Maps {
    /// The mapping of gamepads of the model `guid`.
    pub fn pad(&self, guid: &str) -> PadMap {
        self.pads.get(guid).map(|p| p.0).unwrap_or_default()
    }

    /// Keep `map` for gamepads of the model `guid`, which call themselves `name`; the
    /// default mapping is not kept (a model with none has it).
    pub fn set_pad(&mut self, guid: &str, name: &str, map: PadMap) {
        if map == PadMap::default() {
            self.pads.remove(guid);
        } else {
            self.pads.insert(guid.into(), (map, name.into()));
        }
    }
}

/// What the Mapping window waits for: the next key or gamepad input, to work `control`;
/// then, binding them all in order, the control after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    pub control: Control,
    pub all: bool,
}

impl Capture {
    /// What to wait for once this one is bound.
    pub fn after(self) -> Option<Capture> {
        self.control.next().filter(|_| self.all).map(|control| Capture { control, all: true })
    }
}

/// How far an axis is pushed before the Mapping window takes it for the input meant, and
/// how near its rest it comes back before it can be taken again (of 32767).
pub const AXIS_TAKEN: i32 = 20000;
pub const AXIS_AT_REST: i32 = 8000;

/// Something pressed while the Mapping window waits: a key, or a gamepad's button or axis
/// (the gamepad's model and name, and how far the axis is pushed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen<'a> {
    Key(u32),
    Button { guid: &'a str, name: &'a str, button: u8 },
    Axis { guid: &'a str, name: &'a str, axis: u8, value: i32 },
}

impl Maps {
    /// The Mapping window shows `source`'s mapping (`None`: the keyboard's) and waits for
    /// an input for `c`: if `seen` is one of that source's, pressed far enough, it works
    /// `c` from now on. `None`: it is not; else the control it worked before, if another.
    pub fn take(&mut self, source: &Option<String>, c: Control, seen: Seen) -> Option<Option<Control>> {
        match (seen, source) {
            (Seen::Key(key), None) => Some(self.bind_key(c, key)),
            (Seen::Button { guid, name, button }, Some(s)) if guid == s => Some(self.bind_pad(guid, name, c, PadInput::Button(button))),
            (Seen::Axis { guid, name, axis, value }, Some(s)) if guid == s && value.abs() > AXIS_TAKEN => Some(self.bind_pad(guid, name, c, PadInput::Axis(axis, value > 0))),
            _ => None,
        }
    }

    /// `key` works `c` on the keyboard; the control it worked before, if another.
    pub fn bind_key(&mut self, c: Control, key: u32) -> Option<Control> {
        self.keyboard.bind(c, key)
    }

    /// `input` works `c` on gamepads of the model `guid` (which call themselves `name`);
    /// the control it worked before, if another.
    pub fn bind_pad(&mut self, guid: &str, name: &str, c: Control, input: PadInput) -> Option<Control> {
        let mut m = self.pad(guid);
        let from = m.bind(c, input);
        self.set_pad(guid, name, m);
        from
    }

    /// The mappings the settings hold, with the default for whatever they do not say; and
    /// what in them does not read (each left at its default). `key` reads a key's name.
    pub fn from_host(h: &Host, key: impl Fn(&str) -> Option<u32>) -> (Maps, Vec<String>) {
        let mut bad = Vec::new();
        // One control's input: the default if the file has none for it, none if it has
        // `""`, the default and a complaint if what it has does not read.
        fn read<T: Copy>(text: Option<&String>, default: Option<T>, read: impl Fn(&str) -> Option<T>, bad: impl FnOnce(&str)) -> Option<T> {
            match text.map(|t| t.trim()) {
                None => default,
                Some("") => None,
                Some(t) => read(t).or_else(|| {
                    bad(t);
                    default
                }),
            }
        }
        let mut maps = Maps::default();
        for c in Control::ALL {
            let d = &mut maps.keyboard.0[c as usize];
            *d = read(h.keyboard.get(c.key()), *d, &key, |t| bad.push(format!("keyboard: {} = {t:?} names no key", c.key())));
        }
        for (guid, g) in &h.gamepads {
            let mut m = PadMap::default();
            for c in Control::ALL {
                let d = &mut m.map[c as usize];
                *d = read(g.controls.get(c.key()), *d, PadInput::from_text, |t| bad.push(format!("gamepad {guid}: {} = {t:?} names no button or axis", c.key())));
            }
            if let Some(z) = g.dead_zone {
                m.dead_zone = z.clamp(0, MAX_DEAD_ZONE);
            }
            maps.set_pad(guid, g.name.as_deref().unwrap_or_default(), m);
        }
        (maps, bad)
    }

    /// Put the mappings in the settings: the keyboard's if it is not the default, each
    /// model of gamepad's that is kept. `key_name` names a key.
    pub fn fill(&self, h: &mut Host, key_name: impl Fn(u32) -> String) {
        h.keyboard.clear();
        if self.keyboard != KeyMap::default() {
            h.keyboard = Control::ALL.into_iter().map(|c| (c.key().to_string(), self.keyboard.0[c as usize].map(&key_name).unwrap_or_default())).collect();
        }
        h.gamepads = self
            .pads
            .iter()
            .map(|(guid, (m, name))| {
                let controls = Control::ALL.into_iter().map(|c| (c.key().to_string(), m.map[c as usize].map(PadInput::text).unwrap_or_default())).collect();
                (guid.clone(), GamepadSettings { name: (!name.is_empty()).then(|| name.clone()), dead_zone: Some(m.dead_zone), controls })
            })
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mappings go to the settings and come back; what is the default is not written.
    #[test]
    fn mappings_and_the_settings() {
        let name = |k: u32| format!("k{k}");
        let key = |s: &str| s.strip_prefix('k')?.parse().ok();
        let mut h = Host::default();
        let d = Maps::default();
        d.fill(&mut h, name);
        assert!(h.keyboard.is_empty() && h.gamepads.is_empty());
        assert_eq!(Maps::from_host(&h, key), (d.clone(), vec![]));
        let mut maps = d.clone();
        maps.keyboard.bind(Control::A, 44);
        maps.keyboard.0[Control::Y as usize] = None;
        let mut m = PadMap::default();
        m.bind(Control::LTrig, PadInput::Button(9));
        m.map[Control::Start as usize] = None;
        m.dead_zone = 6000;
        maps.set_pad("0300", "X Pad", m);
        maps.fill(&mut h, name);
        assert_eq!((h.keyboard["a"].as_str(), h.keyboard["y"].as_str(), h.keyboard["b"].as_str(), h.keyboard.len()), ("k44", "", "k27", CONTROLS));
        let g = &h.gamepads["0300"];
        assert_eq!((g.name.as_deref(), g.dead_zone, g.controls["left_trigger"].as_str(), g.controls["start"].as_str()), (Some("X Pad"), Some(6000), "button:left_shoulder", ""));
        assert_eq!(Maps::from_host(&h, key), (maps.clone(), vec![]));
        // Back to the default: out of the settings again.
        d.fill(&mut h, name);
        assert!(h.keyboard.is_empty() && h.gamepads.is_empty());
        // What the file does not say is the default; what does not read is named and the
        // default; a dead zone out of range is brought in.
        h.keyboard = [("b".to_string(), "k9".to_string()), ("x".to_string(), "nonsense".to_string()), ("zz".to_string(), "k1".to_string())].into();
        h.gamepads.insert("0400".into(), GamepadSettings { name: None, dead_zone: Some(99999), controls: [("a".to_string(), "button:fire".to_string()), ("b".to_string(), " axis:right_y- ".to_string())].into() });
        let (got, bad) = Maps::from_host(&h, key);
        assert_eq!(bad.len(), 2, "{bad:?}");
        let mut want = KeyMap::default();
        want.0[Control::B as usize] = Some(9);
        assert_eq!(got.keyboard, want);
        let p = got.pad("0400");
        assert_eq!((p.dead_zone, p.map[Control::A as usize], p.map[Control::B as usize], p.map[Control::X as usize]), (MAX_DEAD_ZONE, Some(PadInput::Button(0)), Some(PadInput::Axis(3, false)), Some(PadInput::Button(2))));
    }

    fn raw(buttons: &[u8], axes: &[(u8, i16)]) -> RawPad {
        let mut r = RawPad::default();
        buttons.iter().for_each(|&b| r.button(b, true));
        axes.iter().for_each(|&(a, v)| r.axis(a, v));
        r
    }

    #[test]
    fn controls_have_names() {
        assert_eq!(Control::ALL.len(), CONTROLS);
        for (i, c) in Control::ALL.into_iter().enumerate() {
            assert_eq!(c as usize, i);
            assert!(!c.label().is_empty() && !c.key().is_empty());
            assert_eq!(c.next(), Control::ALL.get(i + 1).copied());
        }
        let keys: std::collections::BTreeSet<_> = Control::ALL.iter().map(|c| c.key()).collect();
        assert_eq!(keys.len(), CONTROLS);
        assert_eq!((Control::Up.label(), Control::Up.key(), Control::RTrig.key(), Control::RTrig.next()), (tr!("controls.dpad_up"), "dpad_up", "right_trigger", None));
    }

    #[test]
    fn stick_scaling() {
        assert_eq!(stick(0, DEAD_ZONE), 0x80);
        assert_eq!(stick(DEAD_ZONE, DEAD_ZONE), 0x80);
        assert_eq!(stick(-DEAD_ZONE, DEAD_ZONE), 0x80);
        // Just past the dead zone: next to the centre, no jump.
        assert!((0x80..=0x81).contains(&stick(DEAD_ZONE + 1, DEAD_ZONE)));
        assert!((0x7F..=0x80).contains(&stick(-DEAD_ZONE - 1, DEAD_ZONE)));
        assert_eq!(stick(32767, DEAD_ZONE), 0xFF);
        assert_eq!(stick(-32768, DEAD_ZONE), 0x00);
        assert_eq!(stick(-32767, DEAD_ZONE), 0x00);
        // Halfway along the travel beyond the dead zone: halfway along each side.
        let half = DEAD_ZONE + (32767 - DEAD_ZONE) / 2;
        assert!((0xBF..=0xC0).contains(&stick(half, DEAD_ZONE)), "{}", stick(half, DEAD_ZONE));
        assert_eq!(stick(-half, DEAD_ZONE), 0x80 - 0x40);
        // Never decreasing over the whole range, whatever the dead zone; and beyond the
        // range is its end.
        for dz in [0, DEAD_ZONE, MAX_DEAD_ZONE] {
            let mut last = 0;
            for v in (-32768..=32767).step_by(7) {
                let s = stick(v, dz);
                assert!(s >= last, "{v}");
                last = s;
            }
            assert_eq!((stick(-40000, dz), stick(40000, dz), stick(0, dz)), (0x00, 0xFF, 0x80));
        }
        // A wider dead zone centres more of the travel.
        assert_eq!((stick(8000, DEAD_ZONE) > 0x80, stick(8000, 9000)), (true, 0x80));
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

    /// The default gamepad mapping: every control of the controller, and only those
    /// (CAPABILITIES' button half, which the record holds byte-swapped, Maple's order).
    #[test]
    fn the_default_gamepad_mapping() {
        let m = PadMap::default();
        let all = raw(&(0..26).collect::<Vec<u8>>(), &[]);
        let caps = ((accucast_core::maple::controller::CAPABILITIES >> 16) as u16).swap_bytes();
        assert_eq!(m.state(&all).buttons, caps & !(button::UP | button::DOWN | button::LEFT | button::RIGHT));
        for (b, bit) in [(sdl::SOUTH, button::A), (sdl::EAST, button::B), (sdl::WEST, button::X), (sdl::NORTH, button::Y), (sdl::START, button::START), (sdl::DPAD_UP, button::UP), (sdl::DPAD_DOWN, button::DOWN), (sdl::DPAD_LEFT, button::LEFT), (sdl::DPAD_RIGHT, button::RIGHT)] {
            assert_eq!(m.state(&raw(&[b], &[])).buttons, bit, "{b}");
        }
        // Buttons with no place on the controller do nothing.
        assert_eq!(m.state(&raw(&[4, 5, 7, 8, 9, 10, 15, 20], &[(2, 30000), (3, -30000)])), PadState::default());
        // The stick and the triggers, to the unit as before there were mappings.
        let s = m.state(&raw(&[sdl::SOUTH, sdl::START], &[(sdl::LEFT_X, -32768), (sdl::LEFT_Y, 32767), (sdl::RIGHT_TRIGGER, 32767), (sdl::LEFT_TRIGGER, 16384)]));
        assert_eq!(s.buttons, button::A | button::START);
        assert_eq!((s.joy, s.joy2), ((0x00, 0xFF), (0x80, 0x80)));
        assert_eq!((s.ltrig, s.rtrig), (128, 255));
        for v in (-32768..=32767).step_by(101) {
            assert_eq!(m.state(&raw(&[], &[(sdl::LEFT_X, v as i16)])).joy.0, stick(v, DEAD_ZONE), "{v}");
            assert_eq!(m.state(&raw(&[], &[(sdl::LEFT_TRIGGER, v as i16)])).ltrig, trigger(v), "{v}");
        }
        assert_eq!(m.state(&RawPad::default()), PadState::default());
    }

    /// The default keys: what the keyboard did before there were mappings.
    #[test]
    fn the_default_keys() {
        let k = KeyMap::default();
        let held = |keys: &'static [u32]| move |key: u32| keys.contains(&key);
        assert_eq!(k.state(held(&[])), PadState::default());
        // Z: A; Return: Start; Q: left trigger; J: stick left; B is no key of the pad's.
        let s = k.state(held(&[29, 40, 20, 13, 5]));
        assert_eq!(s.buttons, button::A | button::START);
        assert_eq!((s.ltrig, s.rtrig), (0xFF, 0));
        assert_eq!((s.joy, s.joy2), ((0x00, 0x80), (0x80, 0x80)));
        // L with J: the stick centres. Left and right arrows: neither. I: stick up.
        let s = k.state(held(&[40, 13, 15, 80, 79, 82, 12, 14 + 100]));
        assert_eq!(s.buttons, button::START | button::UP);
        assert_eq!(s.joy, (0x80, 0x00));
        assert_eq!(k.state(held(&[14, 15, 26])).joy, (0xFF, 0xFF));
    }

    /// An input has one control: bound to another, it leaves the first.
    #[test]
    fn binding_moves_an_input() {
        let mut k = KeyMap::default();
        // B's key to A: B has none; A's old key does nothing.
        assert_eq!(k.bind(Control::A, 27), Some(Control::B));
        assert_eq!((k.0[Control::A as usize], k.0[Control::B as usize]), (Some(27), None));
        assert_eq!(k.state(|key| key == 29), PadState::default());
        // A new key, and the same key again: nothing moves.
        assert_eq!((k.bind(Control::B, 5), k.bind(Control::B, 5)), (None, None));
        assert_eq!(k.state(|key| key == 5).buttons, button::B);
        let mut m = PadMap::default();
        assert_eq!(m.bind(Control::LTrig, PadInput::Button(9)), None);
        assert_eq!(m.bind(Control::A, PadInput::Axis(sdl::LEFT_TRIGGER, true)), None);
        assert_eq!(m.bind(Control::StickUp, PadInput::Button(sdl::DPAD_UP)), Some(Control::Up));
        // A button on a trigger: all the way. An axis on a button: down from half way. A
        // button on the stick: hard over.
        let s = m.state(&raw(&[9, sdl::DPAD_UP], &[(sdl::LEFT_TRIGGER, 16383)]));
        assert_eq!((s.ltrig, s.buttons, s.joy), (0xFF, 0, (0x80, 0x00)));
        assert_eq!(m.state(&raw(&[], &[(sdl::LEFT_TRIGGER, 16384)])).buttons, button::A);
        // Unbound: nothing works it.
        m.map[Control::A as usize] = None;
        assert_eq!(m.state(&raw(&[sdl::SOUTH], &[(sdl::LEFT_TRIGGER, 32767)])), PadState::default());
    }

    /// The dead zone is the mapping's own.
    #[test]
    fn a_mappings_dead_zone() {
        let mut m = PadMap::default();
        let r = raw(&[], &[(sdl::LEFT_X, 8000)]);
        assert!(m.state(&r).joy.0 > 0x80);
        m.dead_zone = 9000;
        assert_eq!(m.state(&r).joy.0, 0x80);
    }

    #[test]
    fn inputs_as_the_file_has_them() {
        for i in (0..26).map(PadInput::Button).chain((0..6).flat_map(|a| [PadInput::Axis(a, false), PadInput::Axis(a, true)])) {
            assert_eq!(PadInput::from_text(&i.text()), Some(i), "{i:?}");
            assert!(i.label() != "?");
        }
        assert_eq!((PadInput::Button(0).text(), PadInput::Axis(1, false).text(), PadInput::Axis(5, true).text()), ("button:south".into(), "axis:left_y-".into(), "axis:right_trigger+".into()));
        assert_eq!((PadInput::Axis(1, false).label(), PadInput::Axis(1, true).label(), PadInput::Button(6).label()), (tr!("axes.left_y_minus"), tr!("axes.left_y_plus"), tr!("buttons.start")));
        for odd in ["", "south", "button:", "button:fire", "axis:left_x", "axis:+", "axis:up+", "key:4"] {
            assert_eq!(PadInput::from_text(odd), None, "{odd:?}");
        }
        // Names are each their own.
        let names: std::collections::BTreeSet<_> = BUTTONS.iter().map(|b| b.0).collect();
        assert_eq!(names.len(), BUTTONS.len());
    }

    #[test]
    fn raw_pads() {
        let mut r = RawPad::default();
        r.button(3, true);
        r.button(25, true);
        r.button(40, true);
        r.axis(9, 5);
        assert_eq!(r, raw(&[3, 25], &[]));
        r.button(3, false);
        r.button(3, false);
        assert_eq!(r.buttons, 1 << 25);
        assert_eq!((r.amount(PadInput::Button(25)), r.amount(PadInput::Button(3)), r.amount(PadInput::Button(40)), r.amount(PadInput::Axis(9, true))), (32767, 0, 0, 0));
        r.axis(1, -32768);
        assert_eq!((r.amount(PadInput::Axis(1, false)), r.amount(PadInput::Axis(1, true))), (32768, 0));
    }

    /// Binding through the mappings: the keyboard's, a model's; and what is waited for
    /// next.
    #[test]
    fn binding_by_source() {
        let mut maps = Maps::default();
        assert_eq!(maps.bind_key(Control::A, 27), Some(Control::B));
        assert_eq!(maps.keyboard.0[Control::A as usize], Some(27));
        assert_eq!(maps.bind_pad("x", "X Pad", Control::B, PadInput::Button(sdl::SOUTH)), Some(Control::A));
        assert_eq!(maps.bind_pad("x", "X Pad", Control::A, PadInput::Button(9)), None);
        let m = maps.pad("x");
        assert_eq!((m.map[Control::A as usize], m.map[Control::B as usize], maps.pads["x"].1.as_str()), (Some(PadInput::Button(9)), Some(PadInput::Button(sdl::SOUTH)), "X Pad"));
        assert_eq!(maps.pad("y"), PadMap::default());
        let one = Capture { control: Control::A, all: false };
        let all = Capture { control: Control::A, all: true };
        assert_eq!((one.after(), all.after()), (None, Some(Capture { control: Control::B, all: true })));
        assert_eq!(Capture { control: Control::RTrig, all: true }.after(), None);
        assert!(AXIS_AT_REST < AXIS_TAKEN);
    }

    /// What is pressed is taken only if it is the source's whose mapping is shown, and an
    /// axis only once it is pushed far enough.
    #[test]
    fn the_mapping_window_takes_its_sources_inputs() {
        let mut maps = Maps::default();
        let (kb, x) = (None, Some("x".to_string()));
        let button = |guid, button| Seen::Button { guid, name: "Pad", button };
        let axis = |guid, axis, value| Seen::Axis { guid, name: "Pad", axis, value };
        // The keyboard's mapping: keys, and no gamepad's input.
        assert_eq!(maps.take(&kb, Control::A, button("x", 9)), None);
        assert_eq!(maps.take(&kb, Control::A, axis("x", 0, 32767)), None);
        assert_eq!(maps.take(&kb, Control::A, Seen::Key(27)), Some(Some(Control::B)));
        assert_eq!(maps.take(&kb, Control::A, Seen::Key(27)), Some(None));
        // A model's: its own gamepads' inputs, no key and no other model's.
        let before = maps.clone();
        assert_eq!(maps.take(&x, Control::A, Seen::Key(5)), None);
        assert_eq!(maps.take(&x, Control::A, button("y", 9)), None);
        assert_eq!(maps.take(&x, Control::A, axis("x", 2, AXIS_TAKEN)), None);
        assert_eq!(maps.take(&x, Control::A, axis("x", 2, -AXIS_TAKEN)), None);
        assert_eq!(maps, before);
        assert_eq!(maps.take(&x, Control::A, button("x", 9)), Some(None));
        assert_eq!(maps.take(&x, Control::X, axis("x", 3, -AXIS_TAKEN - 1)), Some(None));
        assert_eq!(maps.take(&x, Control::Y, axis("x", 0, AXIS_TAKEN + 1)), Some(Some(Control::StickRight)));
        let m = maps.pad("x");
        assert_eq!((m.map[Control::A as usize], m.map[Control::X as usize], m.map[Control::Y as usize], m.map[Control::StickRight as usize]), (Some(PadInput::Button(9)), Some(PadInput::Axis(3, false)), Some(PadInput::Axis(0, true)), None));
        assert_eq!((maps.pads["x"].1.as_str(), maps.pad("y")), ("Pad", PadMap::default()));
    }

    /// Only mappings that are not the default are kept, by model.
    #[test]
    fn mappings_by_model() {
        let mut maps = Maps::default();
        assert_eq!(maps.pad("x"), PadMap::default());
        let mut m = PadMap::default();
        m.bind(Control::A, PadInput::Button(9));
        maps.set_pad("x", "X Pad", m);
        assert_eq!((maps.pad("x"), maps.pad("y"), maps.pads["x"].1.as_str()), (m, PadMap::default(), "X Pad"));
        maps.set_pad("x", "X Pad", PadMap::default());
        assert!(maps.pads.is_empty());
    }
}
