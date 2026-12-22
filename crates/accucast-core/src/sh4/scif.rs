//! The serial port with FIFOs (SCIF, `0xFFE8_0000`; SH7750 hardware manual section 16):
//! the transmit side, in time. KOS writes its debug output here when nothing else takes it,
//! a character at a time once the FIFO holds more than the trigger level, so a program that
//! prints is held to the line's speed: at KOS's 57,600 baud a character is 34,560 CPU
//! cycles.
//!
//! As the manual has it (nothing here is measured on the console yet):
//!
//! - `SCSMR2` (`0x00`): character length, parity and stop bits give a character's bits
//!   (a start bit, 7 or 8 data bits, a parity bit if enabled, 1 or 2 stop bits); `CKS`
//!   (bits 1:0, `n`) and `SCBRR2` (`0x04`, `N`) the bit time, `64 * 2^(2n-1) * (N + 1)`
//!   cycles of the peripheral clock, which is a quarter of the CPU's.
//! - `SCFTDR2` (`0x0C`): a byte into the 16-byte transmit FIFO (lost if it is full). Each
//!   goes to the shift register when the one before has left it.
//! - `SCFSR2` (`0x10`): `TDFE` (bit 5) is set while the FIFO holds no more than the trigger
//!   level (`SCFCR2` bits 5:4: 8, 4, 2, 1), `TEND` (bit 6) once the last bit of the last
//!   character is out. Either is cleared by writing 0 to it after reading it as 1, and
//!   comes back as long as its condition holds. Reset value `0x0060`.
//! - `SCFDR2` (`0x1C`): the transmit FIFO's count in bits 12:8.
//! - `SCFCR2` (`0x18`): `TFRST` (bit 2) empties the transmit FIFO.
//!
//! Not modelled: reception (nothing is ever received: the receive flags and count read 0),
//! the port's interrupts, the transmitter switched off with data waiting (`TE`: the data
//! goes out all the same), and modem control. What is sent is kept for whoever shows it
//! ([`Scif::take_lines`]).

use std::collections::VecDeque;

pub const BASE: u32 = 0xFFE8_0000;
pub const END: u32 = 0xFFE8_0027;

const SCSMR: u32 = 0x00;
const SCBRR: u32 = 0x04;
const SCSCR: u32 = 0x08;
const SCFTDR: u32 = 0x0C;
const SCFSR: u32 = 0x10;
const SCFRDR: u32 = 0x14;
const SCFCR: u32 = 0x18;
const SCFDR: u32 = 0x1C;
const SCSPTR: u32 = 0x20;
const SCLSR: u32 = 0x24;

const TEND: u16 = 0x40;
const TDFE: u16 = 0x20;
const FIFO: usize = 16;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Scif {
    smr: u16,
    brr: u8,
    scr: u16,
    fcr: u16,
    sptr: u16,
    /// `TDFE` and `TEND` as last cleared or set, and which of them were read as 1 since.
    flags: u16,
    read: u16,
    /// When each byte in the FIFO goes to the shift register, and when the last byte
    /// written has all its bits out.
    starts: VecDeque<u64>,
    last_end: u64,
    /// What was sent: whole lines with the cycle their last byte was written, and the
    /// line still open.
    lines: Vec<(u64, String)>,
    open: Vec<u8>,
}

impl Default for Scif {
    fn default() -> Self {
        Self::new()
    }
}

impl Scif {
    pub fn new() -> Self {
        Self { smr: 0, brr: 0xFF, scr: 0, fcr: 0, sptr: 0, flags: TEND | TDFE, read: 0, starts: VecDeque::new(), last_end: 0, lines: Vec::new(), open: Vec::new() }
    }

    /// The port as dcload-serial leaves it for a program at dc-tool's default speed: 57,600
    /// baud, 8 bits, no parity, one stop bit, modem control on, transmitter and receiver
    /// enabled. (At reset it is at 6,100 baud, and KOS leaves the port alone when
    /// dcload-serial started it.)
    pub fn dcload_serial(&mut self, now: u64) {
        self.write(SCSCR, 0, 0xFFFF, now);
        self.write(SCFCR, 0x06, 0xFFFF, now); // both FIFOs emptied
        self.write(SCSMR, 0, 0xFFFF, now);
        self.write(SCBRR, 26, 0xFF, now); // 50 MHz / (32 * 57,600) - 1
        self.write(SCFCR, 0x08, 0xFFFF, now);
        self.write(SCSPTR, 0, 0xFFFF, now);
        self.write(SCSCR, 0x30, 0xFFFF, now);
    }

    /// CPU cycles a character takes on the line.
    pub fn char_cycles(&self) -> u64 {
        let bits = 1 + if self.smr & 0x40 != 0 { 7 } else { 8 } + (self.smr >> 5 & 1) + 1 + (self.smr >> 3 & 1);
        // 64 * 2^(2n-1) peripheral cycles a bit for each of N + 1, four CPU cycles each.
        let bit = (128u64 << (2 * (self.smr & 3))) * (self.brr as u64 + 1);
        bits as u64 * bit
    }

    fn trigger(&self) -> usize {
        8 >> (self.fcr >> 4 & 3)
    }

    /// The flags at `now`: the FIFO as far as it has emptied, and what that sets.
    fn sync(&mut self, now: u64) {
        while self.starts.front().is_some_and(|&s| s <= now) {
            self.starts.pop_front();
        }
        let mut set = 0;
        if self.starts.len() <= self.trigger() {
            set |= TDFE;
        }
        if self.starts.is_empty() && now >= self.last_end {
            set |= TEND;
        }
        self.read &= !(set & !self.flags);
        self.flags |= set;
    }

    /// The word at `off` (from [`BASE`], a multiple of 4), the register in its low bits.
    pub fn read(&mut self, off: u32, now: u64) -> u32 {
        self.sync(now);
        (match off {
            SCSMR => self.smr,
            SCBRR => self.brr as u16,
            SCSCR => self.scr,
            SCFSR => {
                self.read |= self.flags;
                self.flags
            }
            SCFCR => self.fcr,
            SCFDR => (self.starts.len() as u16) << 8,
            SCSPTR => self.sptr,
            SCFTDR | SCFRDR | SCLSR => 0,
            _ => 0,
        }) as u32
    }

    /// Write the bytes `mask` selects of `v` to the word at `off`.
    pub fn write(&mut self, off: u32, v: u32, mask: u32, now: u64) {
        self.sync(now);
        let merge = |old: u16| ((old as u32 & !mask) | (v & mask)) as u16;
        match off {
            SCSMR => self.smr = merge(self.smr) & 0x7B,
            SCBRR if mask & 0xFF != 0 => self.brr = v as u8,
            SCSCR => self.scr = merge(self.scr) & 0xFA,
            SCFTDR if mask & 0xFF != 0 => self.send(v as u8, now),
            SCFSR => {
                // A flag goes to 0 only if it was read as 1, and stays there only while
                // its condition does not hold.
                let keep = merge(self.flags) | !self.read;
                self.flags &= keep;
                self.read &= self.flags;
                self.sync(now);
            }
            SCFCR => {
                self.fcr = merge(self.fcr) & 0xFF;
                if self.fcr & 4 != 0 {
                    self.starts.clear();
                    self.last_end = self.last_end.min(now);
                    self.sync(now);
                }
            }
            SCSPTR => self.sptr = merge(self.sptr) & 0xF3,
            _ => {}
        }
    }

    fn send(&mut self, b: u8, now: u64) {
        if self.fcr & 4 != 0 || self.starts.len() >= FIFO {
            return;
        }
        let start = now.max(self.last_end);
        // (A byte that goes straight to the shift register takes no place in the FIFO.)
        if start > now {
            self.starts.push_back(start);
        }
        self.last_end = start + self.char_cycles();
        match b {
            b'\n' => self.lines.push((now, String::from_utf8_lossy(&std::mem::take(&mut self.open)).into_owned())),
            b'\r' => {}
            _ => self.open.push(b),
        }
        if self.open.len() >= 1024 {
            self.lines.push((now, String::from_utf8_lossy(&std::mem::take(&mut self.open)).into_owned()));
        }
    }

    /// The lines sent since the last call, each with the cycle its end was written; with
    /// `all`, the line still open too.
    pub fn take_lines(&mut self, all: bool) -> Vec<(u64, String)> {
        let mut out = std::mem::take(&mut self.lines);
        if all && !self.open.is_empty() {
            out.push((self.last_end, String::from_utf8_lossy(&std::mem::take(&mut self.open)).into_owned()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KOS's setup: 8 bits, no parity, one stop bit, 57,600 baud, trigger 8.
    fn kos() -> Scif {
        let mut s = Scif::new();
        s.write(SCSMR, 0, 0xFFFF, 0);
        s.write(SCBRR, 26, 0xFF, 0);
        s.write(SCFCR, 0x40, 0xFFFF, 0);
        s.write(SCSCR, 0x30, 0xFFFF, 0);
        s
    }

    #[test]
    fn a_character_takes_its_bits() {
        let s = kos();
        assert_eq!(s.char_cycles(), 10 * 128 * 27);
        let mut t = Scif::new();
        t.write(SCSMR, 0x69, 0xFFFF, 0); // 7 bits, parity, two stop bits, n = 1
        t.write(SCBRR, 9, 0xFF, 0);
        assert_eq!(t.char_cycles(), 11 * 512 * 10);
    }

    #[test]
    fn dcload_leaves_the_port_at_its_speed() {
        let mut s = Scif::new();
        s.write(SCFTDR, b'x' as u32, 0xFF, 0);
        s.dcload_serial(10);
        assert_eq!(s.char_cycles(), kos().char_cycles());
        assert_eq!((s.read(SCSCR, 10), s.read(SCFCR, 10), s.read(SCFSR, 10)), (0x30, 0x08, 0x60));
    }

    #[test]
    fn the_fifo_holds_the_program_to_the_line() {
        let mut s = kos();
        let c = s.char_cycles();
        assert_eq!(s.read(SCFSR, 0), 0x60);
        // The first byte goes straight out; the next nine fill the FIFO past the trigger.
        for i in 0..10u32 {
            assert_eq!(s.read(SCFSR, 100) as u16 & TDFE, TDFE, "byte {i}");
            s.write(SCFTDR, b'a' as u32 + i, 0xFF, 100);
            s.write(SCFSR, 0xFF9F & s.flags as u32, 0xFFFF, 100);
        }
        assert_eq!(s.read(SCFDR, 100), 9 << 8);
        assert_eq!(s.read(SCFSR, 100), 0);
        // One more leaves the FIFO when the first is out: back at the trigger level.
        assert_eq!(s.read(SCFSR, 100 + c - 1), 0);
        assert_eq!(s.read(SCFSR, 100 + c), TDFE as u32);
        assert_eq!(s.read(SCFDR, 100 + c), 8 << 8);
        // The last bit of the tenth byte.
        assert_eq!(s.read(SCFSR, 100 + 10 * c - 1), TDFE as u32);
        assert_eq!(s.read(SCFSR, 100 + 10 * c), (TDFE | TEND) as u32);
        // A flag whose condition holds cannot be cleared; one not read as 1 neither.
        s.write(SCFSR, 0, 0xFFFF, 100 + 10 * c);
        assert_eq!(s.read(SCFSR, 100 + 10 * c), (TDFE | TEND) as u32);
    }

    #[test]
    fn a_full_fifo_loses_bytes_and_lines_are_kept() {
        let mut s = kos();
        for b in b"0123456789abcdefghij\n" {
            s.write(SCFTDR, *b as u32, 0xFF, 0);
        }
        // One in the shift register and sixteen in the FIFO: the rest is lost.
        assert_eq!(s.read(SCFDR, 0), 16 << 8);
        assert_eq!(s.take_lines(true), [(17 * s.char_cycles(), "0123456789abcdefg".to_string())]);
        s.write(SCFCR, 0x44, 0xFFFF, 5);
        assert_eq!(s.read(SCFDR, 5), 0);
        s.write(SCFCR, 0x40, 0xFFFF, 5);
        for b in b"ok\r\nmore" {
            s.write(SCFTDR, *b as u32, 0xFF, 1_000_000);
        }
        assert_eq!(s.take_lines(false), [(1_000_000, "ok".to_string())]);
        assert_eq!(s.take_lines(true)[0].1, "more");
    }
}
