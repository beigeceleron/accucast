//! Which gamepad drives which controller port.
//!
//! Each port says what it wants ([`Want`]): a gamepad of its own choosing, none, or
//! whichever is free. [`assign`] gives each port with a controller in it one of the
//! gamepads plugged in, no gamepad to two ports:
//!
//! 1. A port that names a gamepad gets it while it is plugged in, and nothing else when
//!    it is not (the player meant that one; another would be a surprise).
//! 2. A port that takes whichever is free keeps the one it has, so plugging another in
//!    never moves a gamepad under the player's hands.
//! 3. The rest take the gamepads left over, port A first, in SDL's order. Two gamepads and
//!    two controllers work with nothing set up.
//!
//! A gamepad is named by what it is, not by SDL's number for it, which is new each time
//! one is plugged in ([`PadId`]): the name lasts across runs and replugging.

use crate::options::PORTS;
use crate::settings::{Host, HostPort};

/// A gamepad as the settings name it: SDL's GUID for its model (vendor, product, version,
/// as text) and its place among those of that model plugged in, in SDL's order (two of the
/// same model are told apart by that alone: which is first can change when both are
/// replugged).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadId {
    pub guid: String,
    pub nth: usize,
}

/// `ids`' gamepads named: `(id, GUID)` in SDL's order.
pub fn named<Id: Copy>(plugged: &[(Id, String)]) -> Vec<(Id, PadId)> {
    plugged.iter().enumerate().map(|(i, (id, guid))| (*id, PadId { guid: guid.clone(), nth: plugged[..i].iter().filter(|(_, g)| g == guid).count() })).collect()
}

/// The gamepad a port wants.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Want {
    /// Whichever is free.
    #[default]
    Auto,
    /// None: the port is driven by the keyboard, or by nothing.
    None,
    This(PadId),
}

impl Want {
    /// As the settings file has it: `auto`, `none`, or the gamepad's GUID and place
    /// (`0300...#0`).
    pub fn text(&self) -> String {
        match self {
            Want::Auto => "auto".into(),
            Want::None => "none".into(),
            Want::This(p) => format!("{}#{}", p.guid, p.nth),
        }
    }

    /// [`Want::text`] read back; anything else is whichever is free.
    pub fn from_text(s: &str) -> Want {
        match (s, s.rsplit_once('#').and_then(|(g, n)| Some((g, n.parse().ok()?)))) {
            ("none", _) => Want::None,
            (_, Some((guid, nth))) if !guid.is_empty() => Want::This(PadId { guid: guid.into(), nth }),
            _ => Want::Auto,
        }
    }
}

/// What drives each port's controller: the window's side of the settings' [`Host`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inputs {
    /// The port the keyboard drives.
    pub keyboard: Option<usize>,
    pub want: [Want; PORTS],
    /// What each named gamepad calls itself, to show while it is not plugged in.
    pub names: [String; PORTS],
    /// Gamepads drive their controllers while another program has the focus.
    pub background: bool,
}

impl Inputs {
    pub fn from_host(h: &Host) -> Self {
        Self {
            keyboard: h.ports.iter().position(|p| p.keyboard),
            want: h.ports.each_ref().map(|p| Want::from_text(&p.gamepad)),
            names: h.ports.each_ref().map(|p| p.gamepad_name.clone()),
            background: h.gamepad_in_background,
        }
    }

    pub fn host(&self) -> Host {
        Host {
            ports: std::array::from_fn(|i| HostPort {
                keyboard: self.keyboard == Some(i),
                gamepad: self.want[i].text(),
                gamepad_name: if matches!(self.want[i], Want::This(_)) { self.names[i].clone() } else { String::new() },
            }),
            gamepad_in_background: self.background,
            ..Default::default()
        }
    }

    /// `port` wants `want` (a named gamepad calls itself `name`). A gamepad has one port:
    /// another port that named the same one takes whichever is free instead, and is
    /// returned, to tell the player.
    pub fn choose(&mut self, port: usize, want: Want, name: &str) -> Option<usize> {
        let moved = (0..PORTS).find(|&p| p != port && matches!(want, Want::This(_)) && self.want[p] == want);
        if let Some(p) = moved {
            self.want[p] = Want::Auto;
            self.names[p].clear();
        }
        self.names[port] = if matches!(want, Want::This(_)) { name.into() } else { String::new() };
        self.want[port] = want;
        moved
    }

    /// The keyboard drives `port`'s controller (and so no other's), or stops driving it.
    pub fn set_keyboard(&mut self, port: usize, on: bool) {
        if on {
            self.keyboard = Some(port);
        } else if self.keyboard == Some(port) {
            self.keyboard = None;
        }
    }
}

/// The gamepad for each port: `want` by port, `active` the ports with a controller,
/// `plugged` the gamepads in SDL's order, `now` what each port has.
pub fn assign<Id: Copy + PartialEq>(want: &[Want; PORTS], active: [bool; PORTS], plugged: &[(Id, PadId)], now: [Option<Id>; PORTS]) -> [Option<Id>; PORTS] {
    let mut out = [None; PORTS];
    let free = |out: &[Option<Id>; PORTS], id: &Id| !out.contains(&Some(*id));
    for p in (0..PORTS).filter(|&p| active[p]) {
        if let Want::This(pad) = &want[p]
            && let Some((id, _)) = plugged.iter().find(|(id, x)| x == pad && free(&out, id))
        {
            out[p] = Some(*id);
        }
    }
    let auto = |p: &usize| active[*p] && want[*p] == Want::Auto;
    for p in (0..PORTS).filter(auto) {
        out[p] = now[p].filter(|id| plugged.iter().any(|(x, _)| x == id) && free(&out, id));
    }
    for p in (0..PORTS).filter(auto) {
        if out[p].is_none() {
            out[p] = plugged.iter().map(|(id, _)| *id).find(|id| free(&out, id));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(guid: &str, nth: usize) -> PadId {
        PadId { guid: guid.into(), nth }
    }

    #[test]
    fn gamepads_are_named_by_model_and_place() {
        let plugged = [(7, "xbox".to_string()), (9, "ps".to_string()), (4, "xbox".to_string())];
        assert_eq!(named(&plugged), [(7, pad("xbox", 0)), (9, pad("ps", 0)), (4, pad("xbox", 1))]);
        assert!(named::<u32>(&[]).is_empty());
    }

    #[test]
    fn wants_as_the_file_has_them() {
        for w in [Want::Auto, Want::None, Want::This(pad("030000005e040000120b000007050000", 1)), Want::This(pad("odd#name", 0))] {
            assert_eq!(Want::from_text(&w.text()), w);
        }
        assert_eq!(Want::This(pad("03aa", 2)).text(), "03aa#2");
        for odd in ["", "first", "#1", "03aa#x", "03aa"] {
            assert_eq!(Want::from_text(odd), Want::Auto, "{odd:?}");
        }
    }

    #[test]
    fn inputs_and_the_settings() {
        let d = Inputs::from_host(&Host::default());
        assert_eq!((d.keyboard, &d.want, d.background), (Some(0), &Default::default(), true));
        assert_eq!(d.host(), Host::default());
        let mut i = d.clone();
        // A named gamepad has one port: B names A's, and A goes back to whichever is free.
        assert_eq!(i.choose(0, Want::This(pad("x", 0)), "X Pad"), None);
        assert_eq!(i.choose(2, Want::This(pad("x", 1)), "X Pad"), None);
        assert_eq!(i.choose(1, Want::This(pad("x", 0)), "X Pad"), Some(0));
        assert_eq!((&i.want[0], i.names[0].as_str(), &i.want[1], i.names[1].as_str()), (&Want::Auto, "", &Want::This(pad("x", 0)), "X Pad"));
        // None and whichever-is-free are any number of ports' at once.
        assert_eq!((i.choose(3, Want::None, "ignored"), i.choose(0, Want::None, "")), (None, None));
        assert_eq!((i.want[3].clone(), i.names[3].as_str()), (Want::None, ""));
        // The same port again is no move.
        assert_eq!(i.choose(1, Want::This(pad("x", 0)), "X Pad"), None);
        // The keyboard has one port, or none.
        i.set_keyboard(2, true);
        assert_eq!(i.keyboard, Some(2));
        i.set_keyboard(0, false);
        assert_eq!(i.keyboard, Some(2));
        i.set_keyboard(2, false);
        assert_eq!(i.keyboard, None);
        i.set_keyboard(3, true);
        i.background = false;
        let h = i.host();
        assert_eq!(h.ports.clone().map(|p| p.keyboard), [false, false, false, true]);
        assert_eq!(h.ports.clone().map(|p| p.gamepad), ["none", "x#0", "x#1", "none"]);
        assert_eq!((h.ports[1].gamepad_name.as_str(), h.gamepad_in_background), ("X Pad", false));
        assert_eq!(Inputs::from_host(&h), i);
    }

    #[test]
    fn free_gamepads_go_to_the_ports_in_order() {
        let plugged = named(&[(7, "xbox".to_string()), (9, "ps".to_string()), (4, "xbox".to_string())]);
        let auto: [Want; PORTS] = Default::default();
        let all = [true; PORTS];
        assert_eq!(assign(&auto, all, &plugged, [None; PORTS]), [Some(7), Some(9), Some(4), None]);
        // Only into ports with a controller.
        assert_eq!(assign(&auto, [true, false, false, true], &plugged, [None; PORTS]), [Some(7), None, None, Some(9)]);
        assert_eq!(assign(&auto, [false; PORTS], &plugged, [None; PORTS]), [None; PORTS]);
        assert_eq!(assign::<u32>(&auto, all, &[], [Some(7), None, None, None]), [None; PORTS]);
    }

    #[test]
    fn a_port_keeps_the_gamepad_it_has() {
        let auto: [Want; PORTS] = Default::default();
        let all = [true; PORTS];
        // B has 9; then 7 is plugged in, earlier in SDL's order: A takes it, B keeps its own.
        let plugged = named(&[(7, "xbox".to_string()), (9, "ps".to_string())]);
        assert_eq!(assign(&auto, all, &plugged, [None, Some(9), None, None]), [Some(7), Some(9), None, None]);
        // A had 9 alone: it keeps it, and B gets the new one.
        assert_eq!(assign(&auto, all, &plugged, [Some(9), None, None, None]), [Some(9), Some(7), None, None]);
        // The one a port had is gone: it takes the next free one.
        let left = named(&[(9, "ps".to_string())]);
        assert_eq!(assign(&auto, all, &left, [Some(7), None, None, None]), [Some(9), None, None, None]);
    }

    #[test]
    fn a_named_gamepad_goes_to_its_port_alone() {
        let plugged = named(&[(7, "xbox".to_string()), (9, "ps".to_string()), (4, "xbox".to_string())]);
        let all = [true; PORTS];
        let want = [Want::Auto, Want::This(pad("xbox", 0)), Want::None, Want::This(pad("wii", 0))];
        // B's is taken out of the free ones, even from A, which had it; C wants none; D's
        // is not plugged in and it takes no other.
        assert_eq!(assign(&want, all, &plugged, [Some(7), None, None, None]), [Some(9), Some(7), None, None]);
        // The second of a model.
        let want = [Want::This(pad("xbox", 1)), Want::Auto, Want::Auto, Want::Auto];
        assert_eq!(assign(&want, all, &plugged, [None; PORTS]), [Some(4), Some(7), Some(9), None]);
        // Named by two ports: the first has it.
        let want = [Want::This(pad("ps", 0)), Want::This(pad("ps", 0)), Want::None, Want::None];
        assert_eq!(assign(&want, all, &plugged, [None; PORTS]), [Some(9), None, None, None]);
        // A port with no controller claims nothing: its gamepad is free for the others.
        let want = [Want::Auto, Want::This(pad("xbox", 0)), Want::Auto, Want::Auto];
        assert_eq!(assign(&want, [true, false, false, false], &plugged, [None; PORTS]), [Some(7), None, None, None]);
    }
}
