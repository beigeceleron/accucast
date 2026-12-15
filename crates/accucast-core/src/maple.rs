//! The Maple bus controller in Holly: the DMA that sends command frames to the
//! four controller ports and writes the replies to system RAM.
//!
//! Registers (offsets from `0x005F_6C00`; Sega's architecture manual 8.4.1.2):
//! `SB_MDSTAR` `0x04` command table address, `SB_MDTSEL` `0x10` trigger
//! (bit 0: 0 software, 1 VBlank Out), `SB_MDEN` `0x14` enable, `SB_MDST` `0x18`
//! start (write 1; reads 1 while the DMA runs), `SB_MSYS` `0x80` (timeout in
//! bits 31:16, 20 ns units; rate in bits 9:8).
//!
//! The command table is a run of entries:
//! 1. an instruction: bit 31 last entry, bits 17:16 port, bits 10:8
//!    pattern, bits 7:0 the frame's length in words - 1;
//! 2. the address the reply goes to;
//! 3. the frame, for pattern 0 (normal). Its first word is the header:
//!    command in bits 7:0, recipient in 15:8, sender in 23:16, and the
//!    number of words after the header in 31:24.
//!
//! Other patterns (light-gun mode, reset, NOP) are single instructions: one
//! word, with no reply address and no frame (the manual: "the port outputs the
//! information pattern only, and the transmission data length specification
//! becomes invalid"; its errata call them "single instructions"). Sega's library
//! puts NOPs before the frames it sends to a VMU (Crazy Taxi, Dead or Alive 2),
//! so reading two words for one lost the frame after it and the game never found
//! its VMU. NOT MEASURED: how long a NOP holds the bus; here it takes no time.
//!
//! A port with no device does not answer: after the timeout the controller
//! writes `0xFFFFFFFF` to the reply address (manual: "disconnected"). A
//! [`MapleDevice`] on a port answers with a frame instead: [`controller`] is
//! the standard pad, [`vmu`] the Visual Memory unit that goes into its slots.
//!
//! Timing, in CPU cycles, as `hil/tests/maple_time` measured it on the console
//! (`hil/hw/maple_time.txt`, the cases replayed by `maple_time_as_on_the_console`):
//! - The entries run one after another, each starting where the last ended.
//! - A transfer takes [`START`] cycles to begin; then sending a frame of n words (header
//!   included) takes [`send_cycles`]: 1.78k + 3.074k n at 2 Mbps (`SB_MSYS` bits 9:8 = 0),
//!   3.37k + 6.166k n at 1 Mbps (1). The manual lists only those two; 2 and 3 send about
//!   twice and four times as fast as 0 (one case each).
//! - A device answers at its own pace, whatever the rate: [`ReplyTime`], from the end of
//!   the frame. The words land in RAM 8 at a time (the receive buffer's 32 bytes), each
//!   group as its last word arrives, the rest at the end, always a whole 32 bytes: a
//!   short last group is made up with copies of the reply's header word. (Once, in the
//!   first reply after one the timeout cut off, it was made up with a word of that one
//!   instead: not modelled.)
//! - The timeout (`SB_MSYS` bits 31:16, 20 ns, so 4 cycles a unit) counts from the end of
//!   the frame: a port that does not answer ends then, writing 32 bytes of `0xFF`; so does
//!   one whose reply would start later ([`ReplyTime::starts`]). Timeout 0 ends with the frame
//!   (the console then writes a stale word, here `0xFFFFFFFF`); timeout `0xFFFF` never
//!   ends, answer or not (a transfer still not over after 2 s on the console), until
//!   `SB_MDEN` is cleared.
//! - `SB_MSYS` and `SB_MDTSEL` ignore writes while `SB_MDEN` is set (manual 8.4.1.2
//!   note 3, and the console: [`crate::memmap`]).
//!
//! NOT MEASURED: the VBlank trigger's delay field, what clearing `SB_MDEN` mid-transfer does (here it ends it at once,
//! with no interrupt). `SB_MDAPRO`'s range check is not applied.


pub mod controller;
pub mod script;
pub mod vmu;

pub const BASE: u32 = 0x005F_6C00;
pub const MDSTAR: u32 = 0x04;
pub const MDTSEL: u32 = 0x10;
pub const MDEN: u32 = 0x14;
pub const MDST: u32 = 0x18;
pub const MSYS: u32 = 0x80;
/// `ISTNRM` bit of Maple DMA end.
pub const DMA_END: u32 = 12;
/// The reply of a port that does not answer.
pub const NO_RESPONSE: u32 = 0xFFFF_FFFF;

/// How a device's reply comes back, in CPU cycles from the end of the frame: word i
/// (from 1) arrives at `first + per_word * i`, and the transfer goes on `tail` past the
/// last word (negative: the last, short group comes sooner than the pace says). A
/// timeout shorter than `starts` loses the reply.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyTime {
    pub first: u64,
    pub per_word: u64,
    pub tail: i64,
    pub starts: u64,
}

impl ReplyTime {
    /// The console's controller answering `GETCOND` (`hil/hw/maple_time.txt`).
    pub const PAD_GETCOND: ReplyTime = ReplyTime { first: 4100, per_word: 6645, tail: 1500, starts: 11_600 };
}

/// Something plugged into a port.
pub trait MapleDevice {
    /// Answer a frame (header first). `None` means no answer: the port times out.
    fn frame(&mut self, frame: &[u32]) -> Option<Vec<u32>>;

    /// How long the answer `reply` to `frame` takes to come back.
    fn reply_time(&self, frame: &[u32], reply: &[u32]) -> ReplyTime {
        let _ = (frame, reply);
        ReplyTime::PAD_GETCOND
    }

    /// The device's state for a save state ([`crate::state`]): what it holds that a
    /// program can see. The device itself (and any handle the host keeps on it, a pad a
    /// window writes, a card it saves) comes from the run's flags.
    fn save(&self) -> Vec<u8> {
        Vec::new()
    }

    /// Take back what [`MapleDevice::save`] gave.
    fn load(&mut self, state: &[u8]) -> Result<(), crate::state::Error> {
        let _ = state;
        Ok(())
    }

    /// A transfer starts. A controller takes what its pad holds now, and answers with
    /// that until the next transfer: what a player does reaches the console at a known
    /// cycle, where a [`script::Recorder`] can write it down. The state taken, for a
    /// controller.
    fn latch(&mut self) -> Option<controller::PadState> {
        None
    }

    /// The state last taken ([`MapleDevice::latch`]), for a controller.
    fn pad_seen(&self) -> Option<controller::PadState> {
        None
    }

    /// What the device shows and whether it sounds, for a VMU: for a host's window.
    fn screen(&self) -> Option<vmu::Screen> {
        None
    }
}

/// CPU cycles from the start of a transfer to its first entry.
pub const START: u64 = 270;

/// CPU cycles to send a frame of `words` words (header included) at `SB_MSYS`'s rate.
pub fn send_cycles(msys: u32, words: u64) -> u64 {
    let (fixed, per_word) = match (msys >> 8) & 3 {
        0 => (1780, 3074),
        1 => (3370, 6166),
        2 => (890, 1537),
        _ => (445, 768),
    };
    fixed + per_word * words
}

/// Reads and writes of system RAM for the DMA (physical addresses).
pub trait Ram {
    fn read32(&mut self, a: u32) -> u32;
    fn write32(&mut self, a: u32, v: u32);
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct Maple {
    /// The device plugged into each port (unit 0: a controller, a keyboard...).
    #[serde(skip)]
    pub ports: [Option<Box<dyn MapleDevice>>; 4],
    /// The expansion slots of each port's device (units 1-5): VMUs, jump packs.
    #[serde(skip)]
    pub slots: [[Option<Box<dyn MapleDevice>>; 5]; 4],
    /// The reply words still to land: (CPU cycle, address, words), in time order.
    pending: std::collections::VecDeque<(u64, u32, Vec<u32>)>,
    /// The CPU cycle the transfer in flight ends.
    done_at: Option<u64>,
    /// A transfer that never ends (timeout `0xFFFF`) is in flight.
    hung: bool,
    /// Transfers started, for tests and tracing.
    pub transfers: u64,
    /// Controller input played at set times ([`script`]), applied as each transfer starts.
    #[serde(skip)]
    pub script: Option<script::Script>,
    /// The controllers' input written down as it is read ([`script::Recorder`]).
    #[serde(skip)]
    pub record: Option<script::Recorder>,
}

impl Maple {
    pub fn new() -> Self {
        Self::default()
    }

    /// What each port's controller last gave a transfer (nothing pressed where there is
    /// none): where a [`script::Recorder`] starts from.
    pub fn pads_seen(&self) -> [controller::PadState; 4] {
        std::array::from_fn(|p| self.ports[p].as_ref().and_then(|d| d.pad_seen()).unwrap_or_default())
    }

    pub fn busy(&self) -> bool {
        self.done_at.is_some() || self.hung
    }

    pub fn next_event(&self) -> Option<u64> {
        self.pending.front().map(|p| p.0).or(self.done_at)
    }

    /// `SB_MDEN` cleared: a transfer in flight stops where it is, with no DMA end.
    pub fn disable(&mut self) {
        self.pending.clear();
        self.done_at = None;
        self.hung = false;
    }

    /// Run the command table at `table`, now. `msys` is `SB_MSYS`.
    pub fn start(&mut self, ram: &mut impl Ram, table: u32, msys: u32, now: u64) {
        if self.busy() {
            return;
        }
        if let Some(s) = &mut self.script {
            s.apply(now);
        }
        // The pads are read here, once a transfer, whoever writes them.
        for (port, dev) in self.ports.iter_mut().enumerate() {
            if let Some(s) = dev.as_mut().and_then(|d| d.latch())
                && let Some(r) = &mut self.record
            {
                r.see(now, port, s);
            }
        }
        let timeout = (msys >> 16) as u64;
        let mut t = now + START;
        let mut a = table & 0x1FFF_FFE0;
        // A table runs at most to the end of RAM; stop runaway tables there.
        for _ in 0..1024 {
            let ins = ram.read32(a);
            a += 4;
            let port = ((ins >> 16) & 3) as usize;
            if (ins >> 8) & 7 == 0 {
                let reply_to = ram.read32(a) & 0x1FFF_FFFF;
                a += 4;
                let n = (ins & 0xFF) as usize + 1;
                let frame: Vec<u32> = (0..n as u32).map(|i| ram.read32(a + 4 * i)).collect();
                a += 4 * n as u32;
                t += send_cycles(msys, n as u64);
                if timeout == 0xFFFF {
                    // (The frame still reaches the device.)
                    self.deliver(port, &frame);
                    self.hung = true;
                    break;
                }
                let reply = self.deliver(port, &frame).map(|r| {
                    let rt = self.reply_time_of(port, &frame, &r);
                    (r, rt)
                });
                match reply {
                    Some((words, rt)) if timeout != 0 && 4 * timeout >= rt.starts => {
                        let arrive = |i: usize| t + rt.first + rt.per_word * i as u64;
                        for (g, chunk) in words.chunks(8).enumerate() {
                            let at = if chunk.len() == 8 { arrive(8 * g + 8) } else { arrive(words.len()).saturating_add_signed(rt.tail) };
                            let mut block = chunk.to_vec();
                            block.resize(8, words[0]);
                            self.pending.push_back((at, reply_to + 32 * g as u32, block));
                        }
                        t = arrive(words.len()).saturating_add_signed(rt.tail);
                    }
                    _ => {
                        t += 4 * timeout;
                        self.pending.push_back((t, reply_to, vec![NO_RESPONSE; 8]));
                    }
                }
            }
            if ins & 0x8000_0000 != 0 {
                break;
            }
        }
        self.transfers += 1;
        if !self.hung {
            self.done_at = Some(t.max(now + 1));
        }
    }

    /// The reply time of the unit [`Maple::deliver`] gave `frame` to.
    fn reply_time_of(&self, port: usize, frame: &[u32], reply: &[u32]) -> ReplyTime {
        let to = (frame[0] >> 8) & 0x3F;
        let dev = if to & 0x20 != 0 { self.ports[port].as_ref() } else { self.slots[port][(to & 0x1F).trailing_zeros() as usize].as_ref() };
        dev.map_or(ReplyTime::PAD_GETCOND, |d| d.reply_time(frame, reply))
    }

    /// Hand a frame to the unit its header names: the port's own device for
    /// address bit 5, else the expansion slot of the lowest of bits 4:0. The
    /// port device's replies say in their sender address which slots hold
    /// something (bits 4:0), as KOS reads them (`vbl_chk_subdevs`).
    fn deliver(&mut self, port: usize, frame: &[u32]) -> Option<Vec<u32>> {
        let to = (frame[0] >> 8) & 0x3F;
        if to & 0x20 != 0 {
            let mask = self.slots[port].iter().enumerate().filter(|(_, d)| d.is_some()).fold(0, |m, (i, _)| m | 1 << i);
            let mut r = self.ports[port].as_mut()?.frame(frame)?;
            if let Some(h) = r.first_mut() {
                *h |= mask << 16;
            }
            Some(r)
        } else if to & 0x1F != 0 {
            // A slot is only reachable through a device in the port.
            self.ports[port].as_ref()?;
            self.slots[port][(to & 0x1F).trailing_zeros() as usize].as_mut()?.frame(frame)
        } else {
            None
        }
    }

    /// Write the reply words that have landed by `now`; if the transfer in flight has
    /// ended, say so.
    pub fn advance(&mut self, ram: &mut impl Ram, now: u64) -> bool {
        while self.pending.front().is_some_and(|p| p.0 <= now) {
            let (_, at, words) = self.pending.pop_front().unwrap();
            for (i, w) in words.iter().enumerate() {
                ram.write32(at + 4 * i as u32, *w);
            }
        }
        if !self.done_at.is_some_and(|t| t <= now) {
            return false;
        }
        self.done_at = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Mem(HashMap<u32, u32>);
    impl Ram for Mem {
        fn read32(&mut self, a: u32) -> u32 {
            *self.0.get(&a).unwrap_or(&0)
        }
        fn write32(&mut self, a: u32, v: u32) {
            self.0.insert(a, v);
        }
    }

    /// Answers DEVINFO (1) with DEVSTATUS (5) and 28 words of data.
    struct Pad;
    impl MapleDevice for Pad {
        fn frame(&mut self, f: &[u32]) -> Option<Vec<u32>> {
            (f[0] & 0xFF == 1).then(|| {
                let mut r = vec![0x1C00_2005 | (f[0] & 0xC000)];
                r.extend([0u32; 28]);
                r
            })
        }
    }

    /// The manual's example: a Device Request to each of the four ports.
    fn table(m: &mut Mem) {
        for p in 0..4u32 {
            let e = 0x0C70_0000 + 12 * p;
            m.write32(e, p << 16 | if p == 3 { 0x8000_0000 } else { 0 });
            m.write32(e + 4, 0x0C80_0000 + 0x100 * p);
            m.write32(e + 8, 0x0100_0001 | (0x20 + 0x40 * p) << 8 | (0x40 * p) << 16);
        }
    }

    #[test]
    fn empty_ports_time_out_with_ffffffff() {
        let mut m = Mem::default();
        table(&mut m);
        let mut mp = Maple::new();
        // timeout 0xC350 = 1 ms, 2 Mbps
        mp.start(&mut m, 0x0C70_0000, 0xC350_0000, 1000);
        assert!(mp.busy());
        // Each port: its one-word frame, then the timeout (4 cycles a unit); the first
        // port's 32 bytes of 0xFF land as its timeout ends.
        let port = send_cycles(0xC350_0000, 1) + 4 * 0xC350;
        let t = mp.next_event().unwrap();
        assert_eq!(t, 1000 + START + port);
        assert!(!mp.advance(&mut m, t - 1));
        assert_eq!(m.read32(0x0C80_0000), 0);
        assert!(!mp.advance(&mut m, t));
        assert_eq!(m.read32(0x0C80_001C), NO_RESPONSE);
        let end = 1000 + START + 4 * port;
        assert!(!mp.advance(&mut m, end - 1));
        assert!(mp.advance(&mut m, end));
        for p in 0..4 {
            assert_eq!(m.read32(0x0C80_0000 + 0x100 * p), NO_RESPONSE);
        }
        assert!(!mp.busy());
    }

    #[test]
    fn a_device_answers_its_port() {
        let mut m = Mem::default();
        table(&mut m);
        let mut mp = Maple::new();
        mp.ports[1] = Some(Box::new(Pad));
        mp.start(&mut m, 0x0C70_0000, 0xC350_0000, 0);
        while let Some(t) = mp.next_event() {
            mp.advance(&mut m, t);
        }
        assert_eq!(m.read32(0x0C80_0100), 0x1C00_2005 | 0x4000);
        assert_eq!(m.read32(0x0C80_0000), NO_RESPONSE);
    }

    /// A controller's pad is read once as a transfer starts; a recorder writes each
    /// change down at that transfer's cycle, and the script it makes, played on another
    /// console, gives the same answers at the same transfers.
    #[test]
    fn input_is_recorded_at_the_transfer_that_reads_it() {
        use controller::{Controller, PadState, button};
        let held = |b| PadState { buttons: b, ..Default::default() };
        // One GETCOND to port A, the reply to 0x0C80_0000.
        let poll = |mp: &mut Maple, now: u64| {
            let mut m = Mem::default();
            m.write32(0x0C70_0000, 0x8000_0001);
            m.write32(0x0C70_0004, 0x0C80_0000);
            m.write32(0x0C70_0008, 0x0100_2009);
            m.write32(0x0C70_000C, controller::FUNC_CONTROLLER);
            mp.start(&mut m, 0x0C70_0000, 0xC350_0000, now);
            while let Some(t) = mp.next_event() {
                mp.advance(&mut m, t);
            }
            m.read32(0x0C80_0008)
        };
        let play = [(1_000_000, 0), (2_000_000, button::A), (3_000_000, button::A), (4_000_000, button::A | button::LEFT), (5_000_000, 0)];
        let mut mp = Maple::new();
        let (c, pad) = Controller::new();
        mp.ports[0] = Some(Box::new(c));
        mp.record = Some(script::Recorder::new("a.input".into(), "", mp.pads_seen()));
        let mut answers = Vec::new();
        for (now, b) in play {
            pad.set(held(b));
            answers.push(poll(&mut mp, now));
        }
        assert_eq!(mp.pads_seen()[0], held(0));
        let r = mp.record.as_mut().unwrap();
        assert_eq!(r.events().iter().map(|e| e.at).collect::<Vec<_>>(), [2_000_000, 4_000_000, 5_000_000]);
        let Some(script::Output::Replace(text)) = r.take_output() else { panic!() };

        let mut mp = Maple::new();
        let (c, pad) = Controller::new();
        mp.ports[0] = Some(Box::new(c));
        mp.script = Some(script::Script::new(script::parse(&text).unwrap(), [Some(pad), None, None, None]));
        let again: Vec<u32> = play.iter().map(|&(now, _)| poll(&mut mp, now)).collect();
        assert_eq!(again, answers);
        assert_eq!(answers[3] & 0xFFFF, (0xFFFF & !(button::A | button::LEFT)) as u32);
    }
}
