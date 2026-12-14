//! The standard Dreamcast controller as a Maple device.
//!
//! It answers the frames KOS's Maple driver sends (kernel/arch/dreamcast/hardware/maple):
//! - `DEVINFO` (1): `DEVINFO` (5) with the 112-byte device record, which is
//!   function `0x01000000` (controller), capabilities `0xFE060F00` (A, B, X,
//!   Y, Start, D-pad, both triggers, one analog stick), area `0xFF`, the
//!   product name and licence text, and standby/maximum power 43/50 mA;
//! - `ALLINFO` (2): `ALLINFO` (6), the same record and 80 bytes of version text
//!   ([`Firmware::version`]);
//! - `GETCOND` (9) for the controller function: `DATATRF` (8) with the
//!   function and the 8-byte condition (buttons active low, right and left
//!   trigger, stick X and Y, second stick X and Y; sticks centred at `0x80`);
//! - `RESET` (3) and `KILL` (4): `OK` (7);
//! - `GETCOND` for another function: `BADFUNC` (-2); anything else: `BADCMD` (-3).
//!
//! The reply header is response, recipient (the request's sender), sender (the
//! request's recipient, with a bit per expansion unit present, none here), and
//! the length in words. A frame for an expansion slot (address without bit 5)
//! gets no answer: nothing is plugged into the controller.
//!
//! `DEVINFO`, `ALLINFO`, `GETCOND` and the `BADCMD`s are word for word the HIL
//! console's controller's (`hil/tests/maple_info`, `hil/hw/maple_info.txt`), and so is
//! the sender address: bit 0 clear, nothing in the slots. The `BADFUNC` code is only
//! KOS's report of it (KOS keeps the raw reply of a failed frame to itself).
//!
//! The HIL console's two pads run different firmware ([`Firmware`]): the one in port A
//! (1999) is the default; the other (1998, measured in port B: `hil/hw/maple_info_two.txt`,
//! `maple_time_two.txt`) says another version and sends its words about 1% faster.
//!
//! The state is shared through a [`Pad`] handle, so whoever drives input can
//! keep it after the controller is plugged into a port, on any thread.

use super::{MapleDevice, ReplyTime};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub const FUNC_CONTROLLER: u32 = 0x0100_0000;
/// A, B, X, Y, Start, D-pad; right and left trigger; analog X and Y.
pub const CAPABILITIES: u32 = 0xFE06_0F00;

/// Buttons, as KOS's `CONT_*` bits (1 = pressed here; the wire is active low).
pub mod button {
    pub const C: u16 = 1 << 0;
    pub const B: u16 = 1 << 1;
    pub const A: u16 = 1 << 2;
    pub const START: u16 = 1 << 3;
    pub const UP: u16 = 1 << 4;
    pub const DOWN: u16 = 1 << 5;
    pub const LEFT: u16 = 1 << 6;
    pub const RIGHT: u16 = 1 << 7;
    pub const Z: u16 = 1 << 8;
    pub const Y: u16 = 1 << 9;
    pub const X: u16 = 1 << 10;
    pub const D: u16 = 1 << 11;
}

/// What the player is doing with the pad.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadState {
    /// Pressed buttons ([`button`]).
    pub buttons: u16,
    pub rtrig: u8,
    pub ltrig: u8,
    /// Stick position, `0x80` centred.
    pub joy: (u8, u8),
    pub joy2: (u8, u8),
}

impl Default for PadState {
    fn default() -> Self {
        Self { buttons: 0, rtrig: 0, ltrig: 0, joy: (0x80, 0x80), joy2: (0x80, 0x80) }
    }
}

impl PadState {
    /// All of it in one word: buttons, triggers, then the sticks, a byte each.
    fn pack(self) -> u64 {
        self.buttons as u64
            | (self.rtrig as u64) << 16
            | (self.ltrig as u64) << 24
            | (self.joy.0 as u64) << 32
            | (self.joy.1 as u64) << 40
            | (self.joy2.0 as u64) << 48
            | (self.joy2.1 as u64) << 56
    }

    fn unpack(w: u64) -> Self {
        let b = |n: u32| (w >> n) as u8;
        Self { buttons: w as u16, rtrig: b(16), ltrig: b(24), joy: (b(32), b(40)), joy2: (b(48), b(56)) }
    }
}

/// A handle on a controller's state that any thread can write: a window's input
/// thread sets it, the controller reads it when a `GETCOND` asks (each Maple poll). The
/// state is one atomic word, so a poll never sees half of a change.
#[derive(Clone, Debug)]
pub struct Pad(Arc<AtomicU64>);

impl Pad {
    /// Nothing pressed, sticks centred.
    pub fn new() -> Self {
        Self(Arc::new(AtomicU64::new(PadState::default().pack())))
    }

    pub fn get(&self) -> PadState {
        PadState::unpack(self.0.load(Ordering::Acquire))
    }

    pub fn set(&self, s: PadState) {
        self.0.store(s.pack(), Ordering::Release);
    }

    /// Change the state with `f` as one step, against other writers too (a key's
    /// press and another's release from different places).
    pub fn update(&self, f: impl Fn(PadState) -> PadState) {
        let _ = self.0.try_update(Ordering::AcqRel, Ordering::Acquire, |w| Some(f(PadState::unpack(w)).pack()));
    }
}

impl Default for Pad {
    fn default() -> Self {
        Self::new()
    }
}

/// Which firmware the pad runs: what `ALLINFO` says and how fast it sends.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Firmware {
    /// Version 1.100 (1999): the HIL console's pad in port A.
    #[default]
    V1100,
    /// Version 1.010 (1998): the HIL console's second pad.
    V1010,
}

impl Firmware {
    /// Its version text, the 80 bytes `ALLINFO` adds to the device record.
    pub fn version(self) -> &'static [u8; 80] {
        match self {
            Firmware::V1100 => b"Version 1.100,1999/08/05,315-6275      ,Analog Module : The 4th Edition.5/8 ,AD1",
            Firmware::V1010 => b"Version 1.010,1998/09/28,315-6211-AB   ,Analog Module : The 4th Edition.5/8  +DF",
        }
    }

    /// Cycles a reply word takes (`maple_time.txt`, `maple_time_two.txt`).
    fn per_word(self) -> u64 {
        match self {
            Firmware::V1100 => ReplyTime::PAD_GETCOND.per_word,
            Firmware::V1010 => 6588,
        }
    }
}

pub struct Controller {
    pad: Pad,
    /// What the pad held as the last transfer started: what the console is told.
    seen: PadState,
    firmware: Firmware,
}

// Cycles from the end of the frame to the reply's first word, less one word's time
// ([`ReplyTime::first`]), by what the controller answers (`hil/hw/maple_time.txt`).
const FIRST_DEVINFO: u64 = 2620;
const FIRST_ALLINFO: u64 = 3220;
const FIRST_BADCMD: u64 = 8060;
const FIRST_AGAIN: u64 = 6840;
const FIRST_AGAIN_GETCOND: u64 = 7450;

mod cmd {
    pub const DEVINFO: u32 = 1;
    pub const ALLINFO: u32 = 2;
    pub const RESET: u32 = 3;
    pub const KILL: u32 = 4;
    pub const GETCOND: u32 = 9;
}

mod resp {
    pub const DEVINFO: u32 = 5;
    pub const ALLINFO: u32 = 6;
    pub const OK: u32 = 7;
    pub const DATATRF: u32 = 8;
    pub const BADFUNC: u32 = 0xFE;
    pub const BADCMD: u32 = 0xFD;
    pub const AGAIN: u32 = 0xFC;
}

impl Controller {
    /// A controller with nothing pressed, and the handle that drives it.
    pub fn new() -> (Controller, Pad) {
        let pad = Pad::new();
        (Controller::with_pad(pad.clone()), pad)
    }

    /// A controller driven by `pad`, a handle kept elsewhere (for plugging one in again,
    /// or into another port, with the same input).
    pub fn with_pad(pad: Pad) -> Controller {
        Controller { pad, seen: PadState::default(), firmware: Firmware::default() }
    }

    /// The same controller running `firmware`.
    pub fn with_firmware(self, firmware: Firmware) -> Controller {
        Controller { firmware, ..self }
    }

    /// The 112-byte device record, as little-endian words.
    pub fn devinfo() -> Vec<u32> {
        let mut b = Vec::with_capacity(112);
        b.extend(FUNC_CONTROLLER.to_le_bytes());
        b.extend(CAPABILITIES.to_le_bytes());
        b.extend([0u8; 8]); // function_data[1..2]
        b.push(0xFF); // area code: all regions
        b.push(0); // connector direction: up
        b.extend(format!("{:<30}", "Dreamcast Controller").bytes());
        b.extend(format!("{:<60}", "Produced By or Under License From SEGA ENTERPRISES,LTD.").bytes());
        b.extend(430u16.to_le_bytes()); // standby, 0.1 mA units
        b.extend(500u16.to_le_bytes()); // maximum
        debug_assert_eq!(b.len(), 112);
        b.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
    }

    fn condition(&self) -> [u32; 2] {
        let s = self.seen;
        let wire = !s.buttons;
        [
            wire as u32 | (s.rtrig as u32) << 16 | (s.ltrig as u32) << 24,
            s.joy.0 as u32 | (s.joy.1 as u32) << 8 | (s.joy2.0 as u32) << 16 | (s.joy2.1 as u32) << 24,
        ]
    }
}

impl MapleDevice for Controller {
    /// What is pressed (the window or script that writes the pad keeps its handle).
    fn save(&self) -> Vec<u8> {
        crate::state::to_bytes(&self.seen).unwrap()
    }
    fn load(&mut self, state: &[u8]) -> Result<(), crate::state::Error> {
        self.seen = crate::state::from_bytes(state)?;
        self.pad.set(self.seen);
        Ok(())
    }

    fn latch(&mut self) -> Option<PadState> {
        self.seen = self.pad.get();
        Some(self.seen)
    }

    fn pad_seen(&self) -> Option<PadState> {
        Some(self.seen)
    }

    fn frame(&mut self, f: &[u32]) -> Option<Vec<u32>> {
        let h = *f.first()?;
        let (command, to, from) = (h & 0xFF, (h >> 8) & 0xFF, (h >> 16) & 0xFF);
        if to & 0x20 == 0 {
            return None; // an expansion slot: empty
        }
        let reply = |code: u32, data: &[u32]| {
            let mut r = vec![code | from << 8 | to << 16 | (data.len() as u32) << 24];
            r.extend_from_slice(data);
            r
        };
        Some(match command {
            cmd::DEVINFO => reply(resp::DEVINFO, &Self::devinfo()),
            cmd::ALLINFO => {
                let mut d = Self::devinfo();
                d.extend(self.firmware.version().chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())));
                reply(resp::ALLINFO, &d)
            }
            cmd::RESET | cmd::KILL => reply(resp::OK, &[]),
            // GETCOND takes exactly the function word: other lengths get AGAIN.
            cmd::GETCOND if h >> 24 != 1 => reply(resp::AGAIN, &[]),
            cmd::GETCOND if f.get(1) == Some(&FUNC_CONTROLLER) => {
                let [a, b] = self.condition();
                reply(resp::DATATRF, &[FUNC_CONTROLLER, a, b])
            }
            cmd::GETCOND => reply(resp::BADFUNC, &[]),
            // An unknown command: BADCMD with up to 3 words of data, AGAIN with more.
            _ if h >> 24 <= 3 => reply(resp::BADCMD, &[]),
            _ => reply(resp::AGAIN, &[]),
        })
    }

    /// The console's controller's pace (`hil/tests/maple_time`): 6645 cycles a word
    /// (33 us), and before the first word a time that depends on what it answers.
    fn reply_time(&self, frame: &[u32], reply: &[u32]) -> ReplyTime {
        let code = reply.first().map_or(0, |h| h & 0xFF);
        let first = match code {
            resp::DEVINFO => FIRST_DEVINFO,
            resp::ALLINFO => FIRST_ALLINFO,
            resp::DATATRF => ReplyTime::PAD_GETCOND.first,
            resp::AGAIN if frame[0] & 0xFF == cmd::GETCOND => FIRST_AGAIN_GETCOND,
            resp::AGAIN => FIRST_AGAIN,
            // BADCMD; OK and BADFUNC not measured.
            _ => FIRST_BADCMD,
        };
        ReplyTime { first, per_word: self.firmware.per_word(), ..ReplyTime::PAD_GETCOND }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every reply the console's controller gave `hil/tests/maple_info` (port A, nothing
    /// in its slots), word for word.
    #[test]
    fn replies_as_the_consoles_controller() {
        let log = include_str!("../../../../hil/hw/maple_info.txt");
        let (mut c, _pad) = Controller::new();
        let mut n = 0;
        for l in log.lines().filter(|l| l.starts_with("M A0 ")) {
            let (ask, got) = l.split_once(" |").unwrap();
            let ask: Vec<&str> = ask.split(' ').collect();
            let got: Vec<&str> = got.split_whitespace().collect();
            if got.first().is_none_or(|t| t.parse::<i32>().is_err()) {
                continue; // KOS printed its error instead (BADFUNC)
            }
            let words: Vec<u32> = ask[3..].iter().map(|w| u32::from_str_radix(w, 16).unwrap()).collect();
            let cmd: u32 = ask[2].parse().unwrap();
            let mut frame = vec![cmd | 0x20 << 8 | (words.len() as u32) << 24];
            frame.extend(&words);
            let r = c.frame(&frame).unwrap();
            let code = got[0].parse::<i32>().unwrap() as u8 as u32;
            let head = code | u32::from_str_radix(got[1], 16).unwrap() << 8 | u32::from_str_radix(got[2], 16).unwrap() << 16 | u32::from_str_radix(got[3], 16).unwrap() << 24;
            let data: Vec<u32> = got[4..].iter().map(|w| u32::from_str_radix(w, 16).unwrap()).collect();
            assert_eq!(r[0], head, "{l}");
            assert_eq!(r[1..], data[..], "{l}");
            n += 1;
        }
        assert_eq!(n, 5);
    }

    /// KOS's request header for port A, unit 0: cmd | 0x20 << 8 | 0x00 << 16 | len << 24.
    fn req(cmd: u32, len: u32) -> u32 {
        cmd | 0x20 << 8 | len << 24
    }

    /// `hil/hw/pad_session.txt`: the console's pads at rest, and each button pressed alone
    /// on cue, as GETCOND's condition words; the pad's must be the same for the same
    /// [`PadState`]. The stick and triggers covered 0-255 there and rested at 128 and 0.
    #[test]
    fn buttons_as_on_the_console() {
        let log = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../hil/hw/pad_session.txt")).unwrap();
        let cond = |s: PadState| {
            let (mut c, pad) = Controller::new();
            pad.set(s);
            c.latch();
            let r = c.frame(&[req(9, 1), FUNC_CONTROLLER]).unwrap();
            (r[2], r[3])
        };
        let named = [("A", button::A), ("B", button::B), ("X", button::X), ("Y", button::Y), ("START", button::START)]
            .into_iter()
            .chain([("UP", button::UP), ("DOWN", button::DOWN), ("LEFT", button::LEFT), ("RIGHT", button::RIGHT)]);
        let mut steps = std::collections::HashMap::new();
        for l in log.lines().filter(|l| l.starts_with("P ")) {
            let f: Vec<&str> = l.split(' ').collect();
            steps.insert(f[1].to_string(), f[3..f.len() - 1].join(" "));
        }
        let mut checked = 0;
        for l in log.lines().filter(|l| l.starts_with("S ")) {
            let f: Vec<&str> = l.split(' ').collect();
            let v = |i: usize| f[i].parse::<u32>().unwrap();
            let hw = (u32::from_str_radix(f[4], 16).unwrap() | v(5) << 16 | v(6) << 24, v(7) | v(8) << 8 | v(9) << 16 | v(10) << 24);
            let pressed = !hw.0 as u16;
            let what = steps[f[1]].trim_start_matches("D-pad ");
            let state = if f[1] == "0" {
                Some(PadState::default())
            } else {
                named.clone().find(|n| n.0 == what).filter(|n| pressed == n.1).map(|n| PadState { buttons: n.1, ..Default::default() })
            };
            if let Some(s) = state {
                assert_eq!(cond(s), hw, "{l}");
                checked += 1;
            }
        }
        assert!(checked >= 11, "{checked}");
    }

    #[test]
    fn devinfo_record_reads_back_as_kos_struct() {
        let (mut c, _) = Controller::new();
        let r = c.frame(&[req(1, 0)]).unwrap();
        assert_eq!(r[0], 5 | 0x00 << 8 | 0x20 << 16 | 28 << 24);
        assert_eq!(r.len(), 29);
        let bytes: Vec<u8> = r[1..].iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), FUNC_CONTROLLER);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), CAPABILITIES);
        assert_eq!(bytes[16], 0xFF);
        assert_eq!(&bytes[18..48], b"Dreamcast Controller          ");
        assert!(bytes[48..108].starts_with(b"Produced By or Under License From SEGA"));
        assert_eq!(u16::from_le_bytes([bytes[108], bytes[109]]), 430);
    }

    #[test]
    fn getcond_reports_the_pad_active_low() {
        let (mut c, pad) = Controller::new();
        let idle = c.frame(&[req(9, 1), FUNC_CONTROLLER]).unwrap();
        assert_eq!(idle, vec![8 | 0x20 << 16 | 3 << 24, FUNC_CONTROLLER, 0x0000_FFFF, 0x8080_8080]);
        let held = PadState { buttons: button::A | button::START, rtrig: 0x40, ltrig: 0xFF, joy: (0, 0xFF), joy2: (0x80, 0x80) };
        pad.set(held);
        // The pad is read as a transfer starts, not as each frame is answered.
        assert_eq!(c.frame(&[req(9, 1), FUNC_CONTROLLER]).unwrap(), idle);
        assert_eq!(c.latch(), Some(held));
        pad.set(PadState::default());
        let r = c.frame(&[req(9, 1), FUNC_CONTROLLER]).unwrap();
        assert_eq!(r[2], (0xFFFF & !(button::A | button::START)) as u32 | 0x40 << 16 | 0xFF << 24);
        assert_eq!(r[3], 0x8080_FF00);
        // A save state holds what the console was told, and a load gives it back.
        assert_eq!(c.pad_seen(), Some(held));
        let (mut d, pad2) = Controller::new();
        d.load(&c.save()).unwrap();
        assert_eq!((d.pad_seen(), pad2.get()), (Some(held), held));
    }

    #[test]
    fn pad_packs_every_field() {
        let s = PadState { buttons: 0xA5C3, rtrig: 1, ltrig: 2, joy: (3, 4), joy2: (5, 0xFE) };
        assert_eq!(PadState::unpack(s.pack()), s);
        assert_eq!(Pad::new().get(), PadState::default());
    }

    /// Input from another thread reaches the controller's next poll; `update` from two
    /// threads loses neither change.
    #[test]
    fn another_thread_drives_the_pad() {
        let (mut c, pad) = Controller::new();
        let p = pad.clone();
        std::thread::spawn(move || p.set(PadState { buttons: button::B, ..Default::default() })).join().unwrap();
        c.latch();
        let r = c.frame(&[req(9, 1), FUNC_CONTROLLER]).unwrap();
        assert_eq!(r[2] & 0xFFFF, (0xFFFF & !button::B) as u32);

        pad.set(PadState::default());
        let threads: Vec<_> = (0..8u16)
            .map(|i| {
                let p = pad.clone();
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        p.update(|s| PadState { buttons: s.buttons ^ (1 << i), ..s });
                    }
                    p.update(|s| PadState { buttons: s.buttons | 1 << i, ..s });
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(pad.get().buttons, 0xFF);
        let mut c = Controller::with_pad(pad);
        c.latch();
        let r = c.frame(&[req(9, 1), FUNC_CONTROLLER]).unwrap();
        assert_eq!(r[2] & 0xFFFF, 0xFF00);
    }

    #[test]
    fn other_requests() {
        let (mut c, _) = Controller::new();
        assert_eq!(c.frame(&[req(9, 1), 0x0200_0000]).unwrap(), vec![0xFE | 0x20 << 16]);
        assert_eq!(c.frame(&[req(3, 0)]).unwrap(), vec![7 | 0x20 << 16]);
        assert_eq!(c.frame(&[req(12, 0)]).unwrap()[0] & 0xFF, 0xFD);
        assert_eq!(c.frame(&[req(2, 0)]).unwrap().len(), 1 + 48);
        // port A, expansion slot 1 (address 0x01): nothing there
        assert_eq!(c.frame(&[1 | 0x01 << 8]), None);
    }
}
