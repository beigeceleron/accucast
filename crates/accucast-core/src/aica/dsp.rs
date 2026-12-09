//! The AICA's effect DSP: a 128-step microprogram run once a sample, after the slots
//! (manual §8.1.1.8, and Yamaha's AICA document's DSP section), written from those and
//! from what the console showed.
//!
//! # What the console measured
//!
//! - `hil/tests/dsp_ops` (`hil/hw/dsp_ops.txt`): the float format a ring word is read as
//!   ([`unpack`]) and written as ([`pack`]) on every exponent, the NOFL write (bits 23-8)
//!   and the multiply ((X x Y) >> 12, rounded down) are exact.
//! - `hil/tests/dsp_ops2` and `dsp_ops3`: one operation per test, all exact. ACC is 26
//!   bits and wraps; SHIFT 0 and 1 saturate to 24 bits, 2 and 3 wrap; a ring read lands in
//!   a single latch two steps after its step; IWT converts the latch with the NOFL of the
//!   step two back, not its own.
//! - `hil/tests/dsp_slice` and `dsp_reduce`: random programs traced step by step and cut
//!   down until one difference was left. Four things the manual does not say:
//!   - ZERO with NEGB gives B = +1: the negation is an invert and a carry in, and ZERO
//!     clears only the inverted value;
//!   - a step with MWT does not read, whatever MRD says;
//!   - ADRS is added to the address as a signed 12-bit value;
//!   - the slots' wave fetches go through the same read latch as the ring reads.
//! - `hil/tests/dsp_slotfetch`: slot n's fetch lands in the latch at step
//!   (117 + 2n) mod 128.
//! - `hil/tests/dsp_fuzz`: every random program that settles on both the model and the
//!   console settles to the same EFREG and MEMS.
//!
//! NOT MEASURED: which of its samples a PCM slot's fetch is (the chip passes the slot's
//! [`fetched`](super::slot) word); noise or pitch above 1; EXTS other than 0; the power-on
//! state (MDEC_CT starts at 1 here, a guess); contention with the sound CPU for sound
//! RAM (the DSP's accesses here always get through).
//!
//! # A step
//!
//! In the order [`Dsp::sample`] does it: decode MPRO; read INPUTS (MEMS, MIXS << 4 or
//! EXTS << 8, before anything this step writes); load the read latch (a slot's fetch,
//! then a ring read issued two steps earlier); IWT; read TEMP; form B, X and Y; YRL;
//! make SFTREG from the last step's ACC; the new ACC; TWT; FRCL; the ring access (odd
//! steps only); ADRL; EWT. After step 127 MDEC_CT counts down, from the ring's length
//! in words to 1.

/// Word indices into the register space (a register at byte offset `o` is word `o / 4`).
const COEF: usize = 0x3000 / 4;
const MADRS: usize = 0x3200 / 4;
const MPRO: usize = 0x3400 / 4;
const TEMP: usize = 0x4000 / 4;
const MEMS: usize = 0x4400 / 4;
const MIXS: usize = 0x4500 / 4;
const EFREG: usize = 0x4580 / 4;
const EXTS: usize = 0x45C0 / 4;

/// The step at which slot 0's wave fetch lands in the read latch; slot n's lands 2n later.
const FIRST_FETCH_STEP: usize = 117;

/// Sign-extend the low `bits` bits of `v`.
#[inline(always)]
fn sext(v: u32, bits: u32) -> i32 {
    ((v << (32 - bits)) as i32) >> (32 - bits)
}

/// Clamp to a signed 24-bit value.
#[inline(always)]
fn saturate24(v: i32) -> i32 {
    v.clamp(-0x80_0000, 0x7F_FFFF)
}

/// A 24-bit entry stored as two words (TEMP, MEMS): bits 7-0 in the first, 23-8 in the
/// second.
#[inline(always)]
fn read24(regs: &[u16], word: usize) -> i32 {
    sext((regs[word + 1] as u32) << 8 | (regs[word] as u32 & 0xFF), 24)
}

#[inline(always)]
fn write24(regs: &mut [u16], word: usize, v: i32) {
    regs[word] = (v & 0xFF) as u16;
    regs[word + 1] = (v >> 8) as u16;
}

/// A ring word as the DSP reads it: 16-bit float to 24-bit value.
///
/// The word is sign S (bit 15), exponent E (bits 14-11) and mantissa M (bits 10-0).
/// For E 0-11 the 24-bit pattern S, !S, M, eleven zeros (bits 23, 22, 21-11, 10-0) is
/// shifted right arithmetically by E; for E 12-15 the pattern is S, S, M, zeros, shifted
/// right by 11. So `6000` reads as 0, `0000` as `400000`, `8000` as `800000` and `7FFF`
/// as `7FF` (measured on every exponent: `hil/hw/dsp_ops.txt`, the U lines).
pub fn unpack(w: u16) -> i32 {
    let w = w as u32;
    let sign = w >> 15;
    let exp = w >> 11 & 15;
    let mant = w & 0x7FF;
    // Bit 22: the hidden bit (the sign's inverse) below exponent 12, a sign copy above.
    let bit22 = if exp < 12 { sign ^ 1 } else { sign };
    let pattern = sext(sign << 23 | bit22 << 22 | mant << 11, 24);
    pattern >> exp.min(11)
}

/// A 24-bit value as the DSP writes it to the ring as a float: the inverse of [`unpack`].
///
/// S is bit 23 of the value; E counts the bits from 22 down that equal S before the first
/// that differs, at most 12; M is the 11 bits below that first differing bit (bits
/// 21-E to 11-E), or bits 10-0 when E is 12. The word is S in bit 15, E in 14-11 and M in
/// 10-0: 0 writes as `6000`, `7FF` as `67FF`, `800` as `5800` (the P lines of
/// `hil/hw/dsp_ops.txt`).
pub fn pack(v: i32) -> u16 {
    let v = sext(v as u32, 24);
    let sign = (v >> 23 & 1) as u32;
    // Bits 22-0 with the sign's copies turned to zeros; bit 23 and up are then zero too.
    let magnitude = (v ^ (v >> 31)) as u32;
    let exp = (magnitude.leading_zeros() - 9).min(12);
    let mant = (v as u32 >> (11 - exp.min(11))) & 0x7FF;
    (sign << 15 | exp << 11 | mant) as u16
}

/// One step's MPRO fields.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
struct Op {
    tra: u32,
    twt: bool,
    twa: u32,
    xsel: bool,
    ysel: u32,
    ira: u32,
    iwt: bool,
    iwa: u32,
    table: bool,
    mwt: bool,
    mrd: bool,
    ewt: bool,
    ewa: u32,
    adrl: bool,
    frcl: bool,
    shift: u32,
    yrl: bool,
    negb: bool,
    zero: bool,
    bsel: bool,
    nofl: bool,
    masa: u32,
    adreb: bool,
    nxadr: bool,
}

impl Op {
    #[inline(always)]
    fn decode(regs: &[u16], step: usize) -> Op {
        let w = &regs[MPRO + 4 * step..MPRO + 4 * step + 4];
        let (w0, w1, w2, w3) = (w[0] as u32, w[1] as u32, w[2] as u32, w[3] as u32);
        let bit = |w: u32, b: u32| w >> b & 1 != 0;
        Op {
            tra: w0 >> 9 & 0x7F,
            twt: bit(w0, 8),
            twa: w0 >> 1 & 0x7F,
            xsel: bit(w1, 15),
            ysel: w1 >> 13 & 3,
            ira: w1 >> 7 & 0x3F,
            iwt: bit(w1, 6),
            iwa: w1 >> 1 & 0x1F,
            table: bit(w2, 15),
            mwt: bit(w2, 14),
            mrd: bit(w2, 13),
            ewt: bit(w2, 12),
            ewa: w2 >> 8 & 0xF,
            adrl: bit(w2, 7),
            frcl: bit(w2, 6),
            shift: w2 >> 4 & 3,
            yrl: bit(w2, 3),
            negb: bit(w2, 2),
            zero: bit(w2, 1),
            bsel: bit(w2, 0),
            nofl: bit(w3, 15),
            masa: w3 >> 9 & 0x3F,
            adreb: bit(w3, 8),
            nxadr: bit(w3, 7),
        }
    }
}

/// Whether step `step`'s NOFL bit is set.
#[inline(always)]
fn nofl(regs: &[u16], step: usize) -> bool {
    regs[MPRO + 4 * step + 3] & 0x8000 != 0
}

/// The DSP's internal state between steps and samples. Its memories (COEF, MADRS, MPRO,
/// TEMP, MEMS, MIXS, EFREG, EXTS) live in the chip's register space.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Dsp {
    /// The ring's sample counter: added to TEMP and (non-TABLE) ring addresses, counting
    /// down once a sample from the ring's length in words to 1.
    pub mdec_ct: u32,
    /// The accumulator, 26 bits signed.
    pub acc: i32,
    /// SFTREG, the shifter output: the last step's ACC shifted and held to 24 bits.
    pub sftreg: i32,
    /// FRC_REG, Y's source for YSEL 0.
    pub frc_reg: i32,
    /// Y_REG, loaded from INPUTS by YRL.
    pub y_reg: i32,
    /// ADRS_REG, 12 bits, added to ring addresses (signed) by ADREB.
    pub adrs_reg: u32,
    /// The ring-read latch: the last word read from sound RAM (a ring read's or a slot's
    /// fetch), raw, in the low 16 bits.
    pub read_latch: i32,
    /// Each slot's wave fetch this sample, set by the chip before [`Dsp::sample`]: slot n's
    /// lands in the latch at step (117 + 2n) mod 128.
    #[serde(with = "crate::state::arr")]
    pub fetches: [Option<u16>; 64],
    /// A ring read on its way to the latch: it lands at the start of the next odd step,
    /// two steps after the read (reads are on odd steps only).
    in_flight: Option<u16>,
}

impl Default for Dsp {
    fn default() -> Dsp {
        Dsp {
            // The power-on value is not known (not measured); 1 makes the first sample's
            // count the last of a turn of the ring.
            mdec_ct: 1,
            acc: 0,
            sftreg: 0,
            frc_reg: 0,
            y_reg: 0,
            adrs_reg: 0,
            read_latch: 0,
            fetches: [None; 64],
            in_flight: None,
        }
    }
}

impl Dsp {
    /// Run one sample's 128 steps.
    ///
    /// `regs` is the chip's register space as 16-bit words (byte offset / 4), `rbx` the
    /// common register at `0x2804` (RBL in bits 14-13, RBP in 11-0), `ram` sound RAM (a
    /// power of two long).
    pub fn sample(&mut self, regs: &mut [u16], rbx: u16, ram: &mut [u8]) {
        let ring_words = 8192u32 << (rbx >> 13 & 3);
        let ring_mask = ring_words - 1;
        let ring_base = ((rbx & 0xFFF) as usize) << 11;
        let ram_mask = ram.len() - 1;

        for step in 0..128 {
            let op = Op::decode(regs, step);

            // INPUTS, before this step's writes.
            let ira = op.ira as usize;
            let inputs = match ira {
                0x00..=0x1F => read24(regs, MEMS + 2 * ira),
                0x20..=0x2F => {
                    let i = MIXS + 2 * (ira - 0x20);
                    sext((regs[i + 1] as u32) << 4 | (regs[i] as u32 & 0xF), 20) << 4
                }
                0x30..=0x31 => (regs[EXTS + (ira - 0x30)] as i16 as i32) << 8,
                _ => 0,
            };

            // The read latch: a slot's fetch, then a ring read from two steps back. Both
            // only ever land on odd steps.
            if step & 1 == 1 {
                let slot = ((step + 128 - FIRST_FETCH_STEP) & 127) >> 1;
                if let Some(w) = self.fetches[slot] {
                    self.read_latch = w as i32;
                }
                if let Some(w) = self.in_flight.take() {
                    self.read_latch = w as i32;
                }
            }

            if op.iwt {
                let word = self.read_latch as u16;
                let v = if nofl(regs, (step + 126) & 127) { (word as i16 as i32) << 8 } else { unpack(word) };
                write24(regs, MEMS + 2 * op.iwa as usize, v);
            }

            let temp = read24(regs, TEMP + 2 * (op.tra.wrapping_add(self.mdec_ct) & 127) as usize);

            let b = if op.zero {
                op.negb as i32
            } else {
                let src = if op.bsel { self.acc } else { temp };
                if op.negb { src.wrapping_neg() } else { src }
            };

            let x = if op.xsel { inputs } else { temp };
            let y = match op.ysel {
                0 => self.frc_reg,
                1 => (regs[COEF + step] as i16 as i32) >> 3,
                2 => self.y_reg >> 11,
                _ => (self.y_reg >> 4) & 0xFFF,
            };
            if op.yrl {
                self.y_reg = inputs;
            }

            // SFTREG from the last step's ACC.
            self.sftreg = match op.shift {
                0 => saturate24(self.acc),
                1 => saturate24(self.acc.wrapping_mul(2)),
                2 => sext(self.acc.wrapping_mul(2) as u32, 24),
                _ => sext(self.acc as u32, 24),
            };

            let product = ((x as i64 * y as i64) >> 12) as i32;
            self.acc = sext(product.wrapping_add(b) as u32, 26);

            if op.twt {
                write24(regs, TEMP + 2 * (op.twa.wrapping_add(self.mdec_ct) & 127) as usize, self.sftreg);
            }

            if op.frcl {
                self.frc_reg = if op.shift == 3 { self.sftreg & 0xFFF } else { self.sftreg >> 11 };
            }

            // Sound RAM: odd steps only.
            if step & 1 == 1 && (op.mrd || op.mwt) {
                let mut addr = regs[MADRS + op.masa as usize] as u32;
                if op.adreb {
                    addr = addr.wrapping_add(sext(self.adrs_reg, 12) as u32);
                }
                addr = addr.wrapping_add(op.nxadr as u32);
                addr = if op.table { addr & 0xFFFF } else { addr.wrapping_add(self.mdec_ct) & ring_mask };
                let at = (ring_base + 2 * addr as usize) & ram_mask;
                if op.mwt {
                    let w = if op.nofl { (self.sftreg >> 8) as u16 } else { pack(self.sftreg) };
                    ram[at..at + 2].copy_from_slice(&w.to_le_bytes());
                } else {
                    self.in_flight = Some(u16::from_le_bytes([ram[at], ram[at + 1]]));
                }
            }

            if op.adrl {
                let v = if op.shift == 3 { self.sftreg >> 12 } else { inputs >> 16 };
                self.adrs_reg = v as u32 & 0xFFF;
            }

            if op.ewt {
                regs[EFREG + op.ewa as usize] = (self.sftreg >> 8) as u16;
            }
        }

        self.mdec_ct = if self.mdec_ct <= 1 { ring_words } else { self.mdec_ct - 1 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_unpack() {
        assert_eq!(pack(0), 0x6000);
        assert_eq!(unpack(0x6000), 0);
        for v in [1, -1, 0x7F_FFFF, -0x80_0000, 0x12_3400, -0x12_3400, 0x400] {
            assert_eq!(unpack(pack(v)), unpack(pack(unpack(pack(v)))), "{v:x}");
        }
        assert_eq!(unpack(pack(0x40_0000)), 0x40_0000);
        assert_eq!(unpack(pack(-0x40_0000)), -0x40_0000);
    }
}
