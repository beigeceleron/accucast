//! A script of controller input at set console times: what a player would do, played
//! back exactly. Each change is applied to its port's pad at the first Maple transfer
//! that starts at or after its time (the transfer is where the console reads the pads,
//! once a field under KOS), so a run with the same script, clock and disc repeats cycle
//! for cycle however fast the host runs it.
//!
//! One change per line; `#` starts a comment:
//!
//! ```text
//! # time (console seconds)  [port]  what
//! 20        press X            # held from 20 s on
//! 25.5      release X
//! 30        tap A              # pressed for 0.1 s
//! 31        tap A 0.5          # pressed for half a second
//! 32   B    press START        # port B's pad (A without a port)
//! 40        hold UP RIGHT      # exactly these held, the rest released
//! 41        stick 255 128      # the stick's X and Y (128 centred)
//! 42        stick2 0 128       # the second stick
//! 43        ltrig 255          # the left trigger (0 released, 255 fully in)
//! 44        rtrig 0
//! ```
//!
//! Buttons: A B C D X Y Z START UP DOWN LEFT RIGHT. Times need not be in order.

use super::controller::{Pad, PadState, button};
use crate::spg::CPU_HZ;

/// What one line does to the pad's state.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Press(u16),
    Release(u16),
    Hold(u16),
    Stick(u8, u8),
    Stick2(u8, u8),
    Ltrig(u8),
    Rtrig(u8),
}

impl Change {
    fn apply(self, s: PadState) -> PadState {
        match self {
            Change::Press(b) => PadState { buttons: s.buttons | b, ..s },
            Change::Release(b) => PadState { buttons: s.buttons & !b, ..s },
            Change::Hold(b) => PadState { buttons: b, ..s },
            Change::Stick(x, y) => PadState { joy: (x, y), ..s },
            Change::Stick2(x, y) => PadState { joy2: (x, y), ..s },
            Change::Ltrig(v) => PadState { ltrig: v, ..s },
            Change::Rtrig(v) => PadState { rtrig: v, ..s },
        }
    }
}

/// A change at a CPU cycle to the pad in a port (0-3).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub at: u64,
    pub port: usize,
    pub change: Change,
}

/// The script being played: its events in time order, the next one due, and the pads
/// they go to.
#[derive(Default)]
pub struct Script {
    events: Vec<Event>,
    next: usize,
    pads: [Option<Pad>; 4],
}

impl Script {
    /// The script's events (in time order; a tap is a press and a release), played on
    /// `pads` (a port without one has its events dropped, with a note).
    pub fn new(mut events: Vec<Event>, pads: [Option<Pad>; 4]) -> Self {
        // (A stable sort: changes at one time keep their lines' order.)
        events.sort_by_key(|e| e.at);
        Self { events, next: 0, pads }
    }

    /// Apply every change due by CPU cycle `now`.
    /// Pass over the changes due by `now` without making them: a run that loads a save
    /// state has its pads as they were then.
    pub fn skip_to(&mut self, now: u64) {
        while self.events.get(self.next).is_some_and(|e| e.at <= now) {
            self.next += 1;
        }
    }

    pub fn apply(&mut self, now: u64) {
        while let Some(e) = self.events.get(self.next).filter(|e| e.at <= now) {
            if let Some(p) = &self.pads[e.port] {
                let c = e.change;
                p.update(|s| c.apply(s));
            }
            self.next += 1;
        }
    }

    /// Changes not yet applied.
    pub fn left(&self) -> usize {
        self.events.len() - self.next
    }
}

fn buttons(names: &[&str]) -> Result<u16, String> {
    names.iter().try_fold(0, |m, n| {
        let b = match n.to_ascii_uppercase().as_str() {
            "A" => button::A,
            "B" => button::B,
            "C" => button::C,
            "D" => button::D,
            "X" => button::X,
            "Y" => button::Y,
            "Z" => button::Z,
            "START" => button::START,
            "UP" => button::UP,
            "DOWN" => button::DOWN,
            "LEFT" => button::LEFT,
            "RIGHT" => button::RIGHT,
            _ => return Err(format!("no button {n:?} (A B C D X Y Z START UP DOWN LEFT RIGHT)")),
        };
        Ok(m | b)
    })
}

fn byte(s: &str) -> Result<u8, String> {
    s.parse().map_err(|_| format!("{s:?} is not 0-255"))
}

fn seconds(s: &str) -> Result<u64, String> {
    match s.parse::<f64>() {
        Ok(t) if t >= 0.0 && t.is_finite() => Ok((t * CPU_HZ as f64).round() as u64),
        _ => Err(format!("{s:?} is not a time in seconds")),
    }
}

/// Read a script's text into its events (errors name the line).
pub fn parse(text: &str) -> Result<Vec<Event>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let err = |e: String| format!("line {}: {e}", i + 1);
        let w: Vec<&str> = line.split_whitespace().collect();
        let at = seconds(w[0]).map_err(err)?;
        let (port, rest) = match w.get(1).map(|p| p.to_ascii_uppercase()) {
            Some(p) if matches!(p.as_str(), "A" | "B" | "C" | "D") && w.len() > 2 && !w[2].chars().all(|c| c.is_ascii_digit()) => ((p.as_bytes()[0] - b'A') as usize, &w[2..]),
            _ => (0, &w[1..]),
        };
        let Some((&what, args)) = rest.split_first() else {
            return Err(err("nothing to do".into()));
        };
        let two = |args: &[&str]| -> Result<(u8, u8), String> {
            match args {
                [x, y] => Ok((byte(x)?, byte(y)?)),
                _ => Err("wants X and Y, 0-255".into()),
            }
        };
        let one = |args: &[&str]| -> Result<u8, String> {
            match args {
                [v] => byte(v),
                _ => Err("wants one value, 0-255".into()),
            }
        };
        let mut push = |at: u64, change: Change| out.push(Event { at, port, change });
        match what.to_ascii_lowercase().as_str() {
            "press" => push(at, Change::Press(buttons(args).map_err(err)?)),
            "release" => push(at, Change::Release(buttons(args).map_err(err)?)),
            "hold" => push(at, Change::Hold(buttons(args).map_err(err)?)),
            "tap" => {
                // The last word is how long, if it is a number.
                let (names, len) = match args.split_last() {
                    Some((l, names)) if l.parse::<f64>().is_ok() => (names, seconds(l).map_err(err)?),
                    _ => (args, CPU_HZ / 10),
                };
                let b = buttons(names).map_err(err)?;
                push(at, Change::Press(b));
                push(at + len, Change::Release(b));
            }
            "stick" => {
                let (x, y) = two(args).map_err(err)?;
                push(at, Change::Stick(x, y))
            }
            "stick2" => {
                let (x, y) = two(args).map_err(err)?;
                push(at, Change::Stick2(x, y))
            }
            "ltrig" => push(at, Change::Ltrig(one(args).map_err(err)?)),
            "rtrig" => push(at, Change::Rtrig(one(args).map_err(err)?)),
            w => return Err(err(format!("no action {w:?} (press, release, hold, tap, stick, stick2, ltrig, rtrig)"))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = CPU_HZ;

    #[test]
    fn parses_every_form() {
        let e = parse("# a script\n20 press X  # held\n25.5 release x\n30 tap A\n31 tap A Y 0.5\n32 B press START\n40 hold UP RIGHT\n41 stick 255 128\n42 stick2 0 128\n43 ltrig 255\n44 D rtrig 7\n").unwrap();
        let ev = |at: u64, port: usize, change: Change| Event { at, port, change };
        assert_eq!(
            e,
            vec![
                ev(20 * S, 0, Change::Press(button::X)),
                ev(25 * S + S / 2, 0, Change::Release(button::X)),
                ev(30 * S, 0, Change::Press(button::A)),
                ev(30 * S + S / 10, 0, Change::Release(button::A)),
                ev(31 * S, 0, Change::Press(button::A | button::Y)),
                ev(31 * S + S / 2, 0, Change::Release(button::A | button::Y)),
                ev(32 * S, 1, Change::Press(button::START)),
                ev(40 * S, 0, Change::Hold(button::UP | button::RIGHT)),
                ev(41 * S, 0, Change::Stick(255, 128)),
                ev(42 * S, 0, Change::Stick2(0, 128)),
                ev(43 * S, 0, Change::Ltrig(255)),
                ev(44 * S, 3, Change::Rtrig(7)),
            ]
        );
    }

    #[test]
    fn a_port_letter_is_not_taken_for_a_button() {
        // A word after the time is a port only if an action follows it: here A is the button.
        assert_eq!(parse("1 press A").unwrap(), vec![Event { at: S, port: 0, change: Change::Press(button::A) }]);
        assert_eq!(parse("1 B tap B").unwrap()[0], Event { at: S, port: 1, change: Change::Press(button::B) });
    }

    #[test]
    fn errors_name_the_line() {
        assert_eq!(parse("1 press X\n2 press Q").unwrap_err(), "line 2: no button \"Q\" (A B C D X Y Z START UP DOWN LEFT RIGHT)");
        assert_eq!(parse("x press A").unwrap_err(), "line 1: \"x\" is not a time in seconds");
        assert_eq!(parse("1 stick 300 0").unwrap_err(), "line 1: \"300\" is not 0-255");
        assert_eq!(parse("1 jump").unwrap_err(), "line 1: no action \"jump\" (press, release, hold, tap, stick, stick2, ltrig, rtrig)");
        assert_eq!(parse("1").unwrap_err(), "line 1: nothing to do");
    }

    #[test]
    fn plays_changes_as_they_fall_due() {
        let pad = Pad::new();
        let mut s = Script::new(parse("2 release X\n1 press X Y\n3 stick 0 255").unwrap(), [Some(pad.clone()), None, None, None]);
        s.apply(S - 1);
        assert_eq!(pad.get(), PadState::default());
        s.apply(S);
        assert_eq!(pad.get().buttons, button::X | button::Y);
        s.apply(3 * S);
        assert_eq!(pad.get(), PadState { buttons: button::Y, joy: (0, 255), ..Default::default() });
        assert_eq!(s.left(), 0);
    }
}
