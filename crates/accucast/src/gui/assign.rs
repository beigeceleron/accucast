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
