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
//!
//! A time is console seconds, or `@` and the SH-4 cycle itself, which is exact:
//!
//! ```text
//! @3591000000  press START     # 18 s to the cycle
//! ```
//!
//! # Scripts from play
//!
//! A [`Recorder`] writes such a script from what a player does. A controller takes its
//! pad's state once as each Maple transfer starts ([`super::MapleDevice::latch`]), so
//! what the console reads of it changes only there; the recorder is shown each state
//! taken and writes down what changed, at that transfer's cycle. Played back, each
//! change reaches the pad at the transfer it was first read in: the console is given
//! the input it had, cycle for cycle. A recording that starts after power-on goes with
//! a save state of that moment; loading a state saved while recording takes the script
//! back to there ([`Recorder::loaded`]), so a passage can be played again.

use super::controller::{Pad, PadState, button};
use crate::spg::CPU_HZ;
use std::path::{Path, PathBuf};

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

/// The buttons' names, by bit.
const NAMES: [(u16, &str); 12] = [
    (button::A, "A"),
    (button::B, "B"),
    (button::C, "C"),
    (button::D, "D"),
    (button::X, "X"),
    (button::Y, "Y"),
    (button::Z, "Z"),
    (button::START, "START"),
    (button::UP, "UP"),
    (button::DOWN, "DOWN"),
    (button::LEFT, "LEFT"),
    (button::RIGHT, "RIGHT"),
];

/// The event as a script's line, its time in cycles: [`parse`] reads it back the same.
impl std::fmt::Display for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "@{}", self.at)?;
        if self.port != 0 {
            write!(f, " {}", (b'A' + self.port as u8) as char)?;
        }
        let held = |f: &mut std::fmt::Formatter<'_>, what: &str, b: u16| {
            write!(f, " {what}")?;
            NAMES.iter().filter(|n| b & n.0 != 0).try_for_each(|n| write!(f, " {}", n.1))
        };
        match self.change {
            Change::Press(b) => held(f, "press", b),
            Change::Release(b) => held(f, "release", b),
            Change::Hold(b) => held(f, "hold", b),
            Change::Stick(x, y) => write!(f, " stick {x} {y}"),
            Change::Stick2(x, y) => write!(f, " stick2 {x} {y}"),
            Change::Ltrig(v) => write!(f, " ltrig {v}"),
            Change::Rtrig(v) => write!(f, " rtrig {v}"),
        }
    }
}

/// What to do with a [`Recorder`]'s text ([`Recorder::take_output`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    /// Add it to the end of the file.
    Append(String),
    /// It is the whole file, from its first line.
    Replace(String),
}

/// A script being written from play: the changes in what the controllers gave the
/// console, each at the cycle of the Maple transfer that first read it.
pub struct Recorder {
    /// The file the script goes to (whoever runs the machine writes it,
    /// [`Recorder::take_output`]).
    pub path: PathBuf,
    /// The file's first lines: comments saying what the script was recorded with.
    header: String,
    /// What each port's pad last gave.
    last: [PadState; 4],
    events: Vec<Event>,
    /// The states saved while recording: (file, cycle, events by then).
    saved: Vec<(PathBuf, u64, usize)>,
    /// Events already given out, and whether the file must be written whole.
    written: usize,
    whole: bool,
    /// Lines for the end of the file not yet given out (comments).
    notes: String,
}

impl Recorder {
    /// A recording to `path` that starts with the pads as `pads` (at power-on, nothing
    /// pressed; later, [`super::Maple::pads_seen`]). `header` is put first, each line a
    /// comment.
    pub fn new(path: PathBuf, header: &str, pads: [PadState; 4]) -> Self {
        let header = header.lines().map(|l| if l.starts_with('#') { format!("{l}\n") } else { format!("# {l}\n") }).collect();
        Self { path, header, last: pads, events: Vec::new(), saved: Vec::new(), written: 0, whole: true, notes: String::new() }
    }

    /// The pad in `port` gave `s` to the transfer starting at cycle `now`.
    pub fn see(&mut self, now: u64, port: usize, s: PadState) {
        let was = std::mem::replace(&mut self.last[port], s);
        if was == s {
            return;
        }
        let mut push = |change| self.events.push(Event { at: now, port, change });
        let (down, up) = (s.buttons & !was.buttons, was.buttons & !s.buttons);
        if up != 0 {
            push(Change::Release(up));
        }
        if down != 0 {
            push(Change::Press(down));
        }
        if s.joy != was.joy {
            push(Change::Stick(s.joy.0, s.joy.1));
        }
        if s.joy2 != was.joy2 {
            push(Change::Stick2(s.joy2.0, s.joy2.1));
        }
        if s.ltrig != was.ltrig {
            push(Change::Ltrig(s.ltrig));
        }
        if s.rtrig != was.rtrig {
            push(Change::Rtrig(s.rtrig));
        }
    }

    /// The changes written down so far, in time order.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// The console's state at cycle `now` was saved to `file`: loading it later takes
    /// the recording back to here.
    pub fn saved(&mut self, file: &Path, now: u64) {
        self.saved.retain(|s| s.0 != file);
        self.saved.push((file.to_path_buf(), now, self.events.len()));
    }

    /// The state in `file` was loaded, which put the console at cycle `now` with its
    /// pads as `pads`. If it was saved during this recording, the script goes back to
    /// what it was then and the recording goes on from there (true). Any other state
    /// is not one this script leads to: false, and the recording is over.
    pub fn loaded(&mut self, file: &Path, now: u64, pads: [PadState; 4]) -> bool {
        let Some(&(_, _, n)) = self.saved.iter().find(|s| s.0 == file && s.1 == now) else { return false };
        // States saved after that one are of a future that is gone.
        self.saved.retain(|s| s.2 <= n && s.1 <= now);
        if n < self.written {
            self.whole = true;
        }
        self.events.truncate(n);
        self.written = self.written.min(n);
        self.last = pads;
        true
    }

    /// A comment for the end of the file (lost if the recording goes back past it).
    pub fn note(&mut self, text: &str) {
        self.notes += &format!("# {text}\n");
    }

    /// The text not yet given out, and where it goes; `None` if there is nothing new.
    pub fn take_output(&mut self) -> Option<Output> {
        if !self.whole && self.written == self.events.len() && self.notes.is_empty() {
            return None;
        }
        let from = if self.whole { 0 } else { self.written };
        let mut text = if self.whole { self.header.clone() } else { String::new() };
        for e in &self.events[from..] {
            text += &format!("{:<39} # {:.4} s\n", e.to_string(), e.at as f64 / CPU_HZ as f64);
        }
        text += &std::mem::take(&mut self.notes);
        self.written = self.events.len();
        Some(if std::mem::take(&mut self.whole) { Output::Replace(text) } else { Output::Append(text) })
    }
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

/// A line's time as a CPU cycle: console seconds (`20.5`), or `@` and the cycle itself
/// (`@4089750000`).
pub fn time(s: &str) -> Result<u64, String> {
    match s.strip_prefix('@') {
        Some(c) => c.parse().map_err(|_| format!("{s:?} is not a time in cycles (@ and a whole number)")),
        None => seconds(s).map_err(|_| format!("{s:?} is not a time (seconds, or @cycles)")),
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
        let at = time(w[0]).map_err(err)?;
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
        assert_eq!(parse("x press A").unwrap_err(), "line 1: \"x\" is not a time (seconds, or @cycles)");
        assert_eq!(parse("@1.5 press A").unwrap_err(), "line 1: \"@1.5\" is not a time in cycles (@ and a whole number)");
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

    #[test]
    fn times_in_cycles_are_exact() {
        assert_eq!(parse("@3591000001 press A\n@7 B stick 1 2").unwrap(), vec![Event { at: 3_591_000_001, port: 0, change: Change::Press(button::A) }, Event { at: 7, port: 1, change: Change::Stick(1, 2) }]);
        assert_eq!(time("18"), Ok(18 * S));
        assert_eq!(time("@18"), Ok(18));
    }

    #[test]
    fn an_event_reads_back_as_written() {
        let all = NAMES.iter().fold(0, |m, n| m | n.0);
        for change in [Change::Press(button::A), Change::Press(all), Change::Release(button::START | button::UP), Change::Hold(0), Change::Hold(button::Z), Change::Stick(0, 255), Change::Stick2(128, 7), Change::Ltrig(255), Change::Rtrig(0)] {
            for port in 0..4 {
                let e = Event { at: 123_456_789_012, port, change };
                assert_eq!(parse(&e.to_string()), Ok(vec![e]), "{e}");
            }
        }
        assert_eq!(Event { at: 5, port: 1, change: Change::Press(button::B | button::X) }.to_string(), "@5 B press B X");
    }

    /// What a recorder writes, played back at the same transfers, gives each transfer
    /// the pad state it had.
    #[test]
    fn a_recording_plays_back_as_it_was_read() {
        let states = [
            (100, PadState::default()),
            (200, PadState { buttons: button::A | button::UP, ..Default::default() }),
            (300, PadState { buttons: button::UP | button::X, joy: (0, 200), ..Default::default() }),
            (400, PadState { buttons: button::UP | button::X, joy: (0, 200), ..Default::default() }),
            (500, PadState { buttons: 0, joy: (128, 128), joy2: (1, 2), ltrig: 9, rtrig: 255 }),
            (600, PadState::default()),
        ];
        let mut r = Recorder::new("a.input".into(), "made by a test\n# and so on", Default::default());
        for (t, s) in states {
            r.see(t, 0, s);
        }
        let Some(Output::Replace(text)) = r.take_output() else { panic!() };
        assert!(text.starts_with("# made by a test\n# and so on\n@200 press A UP"), "{text}");
        assert_eq!(r.take_output(), None);
        let pad = Pad::new();
        let mut s = Script::new(parse(&text).unwrap(), [Some(pad.clone()), None, None, None]);
        for (t, want) in states {
            s.apply(t);
            assert_eq!(pad.get(), want, "at {t}");
        }
        // More comes as an addition.
        r.see(700, 0, PadState { buttons: button::B, ..Default::default() });
        r.note("the end");
        assert_eq!(r.take_output(), Some(Output::Append(format!("{:<40}# 0.0000 s\n# the end\n", "@700 press B"))));
    }

    /// Loading a state saved while recording takes the script back to it; one from
    /// elsewhere ends the recording.
    #[test]
    fn a_state_loaded_takes_the_recording_back() {
        let a = PadState { buttons: button::A, ..Default::default() };
        let b = PadState { buttons: button::B, ..Default::default() };
        let mut r = Recorder::new("a.input".into(), "", Default::default());
        r.see(100, 0, a);
        r.saved(Path::new("q.state"), 150);
        assert!(matches!(r.take_output(), Some(Output::Replace(_))));
        // Nothing written since the save: going back changes nothing in the file.
        assert!(r.loaded(Path::new("q.state"), 150, [a; 4]));
        assert_eq!(r.take_output(), None);
        r.see(200, 0, b);
        r.see(300, 0, a);
        assert!(matches!(r.take_output(), Some(Output::Append(_))));
        assert_eq!(r.events().len(), 5);
        // Back to the save: the pad is as it was then (A held), and what comes next is
        // written against that.
        assert!(r.loaded(Path::new("q.state"), 150, [a; 4]));
        assert_eq!(r.events(), [Event { at: 100, port: 0, change: Change::Press(button::A) }]);
        r.see(210, 0, a);
        r.see(220, 0, PadState::default());
        let Some(Output::Replace(text)) = r.take_output() else { panic!() };
        assert_eq!(parse(&text).unwrap(), vec![Event { at: 100, port: 0, change: Change::Press(button::A) }, Event { at: 220, port: 0, change: Change::Release(button::A) }]);
        // The same file saved again at another time: only the later save counts.
        r.saved(Path::new("q.state"), 250);
        assert!(!r.loaded(Path::new("q.state"), 150, [a; 4]));
        assert!(!r.loaded(Path::new("other.state"), 250, [a; 4]));
        assert!(r.loaded(Path::new("q.state"), 250, Default::default()));
    }
}
