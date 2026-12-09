//! The SH-4's path to the AICA through Holly's G2 interface, as the CPU sees it: when a
//! write can go, when the chip takes it, when a read can start, and `SB_FFST`.
//!
//! Fitted to `hil/tests/aica_fifo` (`hil/hw/aica_fifo.txt`: n back-to-back 32-bit
//! writes, n = 1 to 20, three times each to registers and to sound RAM, `SB_FFST` traced;
//! 40 writes' issue times; reads behind writes), rms error 23 cycles:
//!
//! - A write waits in the CPU's side of the interface; from [`ISSUE_TO_G2`] cycles after
//!   it was issued the G2 bus carries it to the AICA in [`G2_WORD`] cycles, one word at
//!   a time, into the AICA's buffer of [`AICA_BUFFER`] words.
//! - The AICA takes one word from its buffer every [`AICA_WORD`] cycles (12 of its
//!   clocks); the write takes effect then.
//! - The CPU's side holds [`CPU_SIDE`] words: the next write waits until the word that
//!   many back has crossed the bus (back-to-back writes go at once for about 16, then
//!   one per 56 cycles, then one per 104, as measured).
//! - A read waits until the G2 FIFO is empty and goes ahead of the words still in the
//!   AICA's buffer: it sees only what the AICA has taken (`hil/tests/aica_raw`: the same
//!   word written n times reads as about the n/2-th write).
//! - A store-queue burst (32 bytes) waits for room for its eight words on the CPU's side,
//!   goes into the G2 FIFO at once and crosses the bus at [`BURST_WORD`] cycles a word
//!   (one trace: all 8 words over in about 200 cycles).
//!
//! `SB_FFST` shows the stages a word goes through, in order (the traces show the bits
//! clear in that order, and one write shows bit 5 and never bit 0 (`hil/tests/aica_bus`)):
//! bit 5 until it is in the G2 FIFO (which holds 8 words; at least [`ISSUE_TO_FIFO`]
//! cycles after its issue), bit 4 until it has crossed the bus, bit 0 while it waits in
//! the AICA's buffer. Bits 1-3 (the BBA's, EXT2's and the expansion device's FIFOs) read 1
//! throughout on the console, which has a BBA.
//!
//! While the AICA's own DMA runs the chip holds reads ([`crate::aica::Chip::read_wait`]);
//! the CPU's side then waits, up to G2's TR timeout, after which the read ends with
//! `SB_ISTERR` bit 27.
//!
//! Not modelled: register reads carry the next queued write's data in their upper half
//! (`aica_raw`); what a read cut off by the timeout returns (whatever was last on the
//! 16-bit bus, another device's traffic too: here 0); the AICA's own traffic (sound CPU,
//! DSP) slowing it down; G2 DMA sharing the bus; cache line fills from sound RAM during the
//! AICA's DMA (not held).

use std::collections::VecDeque;

pub const ISSUE_TO_G2: u64 = 80;
pub const G2_WORD: u64 = 56;
pub const BURST_WORD: u64 = 25;
pub const AICA_WORD: u64 = 106;
pub const AICA_BUFFER: usize = 9;
pub const CPU_SIDE: usize = 12;
pub const G2_FIFO: usize = 8;
pub const ISSUE_TO_FIFO: u64 = 80;
/// CPU cycles per G2 clock (`hil/tests/aica_dma`: the TR timeout grew 2046 cycles from
/// `SB_G2TRTO` 0xFF to 0x1FF).
pub const G2_CLOCK: u64 = 8;
/// The bus's cycles to a G2 read's data (`crate::sh4::bsc`'s figure for G2).
pub const AICA_READ: u64 = 249;
/// A read the AICA held while its DMA ran (`hil/tests/aica_dma`, the `V` and `R` lines):
/// cycles to its data from its last half being served in a sample's first clocks, or from
/// the DMA's last word for the first half that waited for it, and per half after that
/// ([`crate::aica::Chip::read_wait`]).
pub const SLOT_TO_DATA: u64 = 180;
pub const END_TO_DATA: u64 = 42;
pub const HALF: u64 = 80;
/// One cut off by the TR timeout (the `O` lines): cycles from the timeout to its end.
pub const TIMEOUT_TO_DATA: u64 = 130;
/// `SB_FFST` bits 1-3.
pub const FFST_OTHERS: u32 = 0x0E;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
struct Word {
    /// Issued; into the G2 FIFO; across the bus; taken by the AICA.
    issue: u64,
    fifo: u64,
    crossed: u64,
    taken: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct WritePath {
    /// Words not yet taken by the AICA, and enough history behind them for the limits.
    words: VecDeque<Word>,
}

impl WritePath {
    pub fn new() -> Self {
        Self::default()
    }

    fn back(&self, k: usize) -> Option<&Word> {
        self.words.len().checked_sub(k).map(|i| &self.words[i])
    }

    /// The first cycle a write ready at `t` can be issued.
    pub fn write_ready(&self, t: u64) -> u64 {
        self.back(CPU_SIDE).map_or(t, |w| t.max(w.crossed))
    }

    /// The first cycle a 32-byte burst ready at `t` can go: when the CPU's side has room
    /// for its eight words.
    pub fn burst_ready(&self, t: u64) -> u64 {
        self.back(CPU_SIDE - 7).map_or(t, |w| t.max(w.crossed))
    }

    /// The first cycle a read ready at `t` can start.
    pub fn read_ready(&self, t: u64) -> u64 {
        self.words.back().map_or(t, |w| t.max(w.crossed))
    }

    fn push_word(&mut self, issue: u64, start: u64, cross: u64, fifo: u64) -> u64 {
        let last = self.words.back().copied();
        let mut s = start.max(last.map_or(0, |w| w.crossed));
        if let Some(w) = self.back(AICA_BUFFER) {
            s = s.max(w.taken);
        }
        let crossed = s + cross;
        let taken = crossed.max(last.map_or(0, |w| w.taken + AICA_WORD));
        self.words.push_back(Word { issue, fifo, crossed, taken });
        // History deeper than the limits look is not needed once it has been taken (the
        // CPU's side holds at most CPU_SIDE words, so this stays short).
        while self.words.len() > CPU_SIDE.max(AICA_BUFFER).max(G2_FIFO) + 8 && self.words[0].taken <= issue {
            self.words.pop_front();
        }
        taken
    }

    /// A 32-bit (or narrower) write issued at `issue` (no earlier than [`Self::write_ready`]):
    /// the cycle the AICA takes it.
    pub fn write(&mut self, issue: u64) -> u64 {
        let fifo = (issue + ISSUE_TO_FIFO).max(self.back(G2_FIFO).map_or(0, |w| w.crossed));
        self.push_word(issue, issue + ISSUE_TO_G2, G2_WORD, fifo)
    }

    /// A 32-byte burst issued at `issue`: the cycle the AICA takes its last word.
    pub fn burst(&mut self, issue: u64) -> u64 {
        let mut taken = issue;
        for _ in 0..8 {
            taken = self.push_word(issue, issue, BURST_WORD, issue);
        }
        taken
    }

    /// `SB_FFST` at cycle `t`.
    pub fn status(&self, t: u64) -> u32 {
        let mut f = FFST_OTHERS;
        for w in self.words.iter().filter(|w| w.issue <= t) {
            if t < w.fifo {
                f |= 0x20;
            } else if t < w.crossed {
                f |= 0x10;
            } else if t < w.taken {
                f |= 0x01;
            }
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// n writes issued back to back (24 cycles apart when nothing holds them), as the
    /// probe's loop does: the cycles at which bit 4 and bit 0 of `SB_FFST` clear.
    fn drain(n: usize) -> (u64, u64) {
        let mut p = WritePath::new();
        let (mut t, mut last) = (10, 10);
        for _ in 0..n {
            t = p.write_ready(t);
            p.write(t);
            last = t;
            t += 24;
        }
        // The cycle after the bit was last seen set, as the fit reads the traces.
        let clear = |bit| (last..100_000u64).filter(|&c| p.status(c) & bit != 0).last().map_or(last, |c| c + 1);
        (clear(0x10), clear(0x01))
    }

    #[test]
    fn drains_as_the_console_does() {
        // hil/hw/aica_fifo.txt, the six runs' (bit 4, bit 0) clear times.
        for (n, g2, aica) in [(4, 302, 465), (8, 526, 889), (12, 754, 1316), (16, 972, 1732), (20, 1314, 2160)] {
            let (a, b) = drain(n);
            assert!(a.abs_diff(g2) <= 60 && b.abs_diff(aica) <= 60, "{n} writes: model {a}, {b}; console {g2}, {aica}");
        }
    }

    #[test]
    fn a_read_goes_ahead_of_the_aica_buffer() {
        let mut p = WritePath::new();
        let taken: Vec<u64> = (0..10).map(|i| p.write(10 + 24 * i)).collect();
        let r = p.read_ready(250);
        let seen = taken.iter().filter(|&&a| a <= r).count();
        assert!((4..=6).contains(&seen), "a read after 10 writes sees {seen} of them (console: about half)");
    }
}
