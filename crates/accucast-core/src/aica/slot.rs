//! The 64 slots, as far as `hil/tests/slot_trace` has measured them (`hil/hw/slot_trace.txt`:
//! the sound CPU reads MIXS0, CA and EG at each sample edge after a key on).
//!
//! # A sample's step
//!
//! Every sample each playing slot takes one step, in slot order: it outputs the sample at
//! its position and then moves on. What a slot does in step k shows in MIXS from the next
//! sample edge on (MIXS holds the sum of the last finished step, the manual's two areas
//! "allocated in alternation"), and in the monitor (CA, EG: MSLC selects the slot) from
//! the slot's own turn in sample k, [`TURN`] clocks a slot into it (`hil/tests/slot_mixs`:
//! CA moved about 8 x the slot's number of clocks after the edge). A key on or off (KYONEX)
//! is latched at the next sample edge and acts in the step at the edge after: a key on
//! during sample n gives the first sample's output in MIXS at the edge of n + 3.
//!
//! # From memory to MIXS
//!
//! - Position: SA plus a count of samples with [`FRAC`] fraction bits, moved by
//!   (1024 + FNS) << (OCT + 8) each step. CA is its whole part.
//! - Data: 16-bit PCM; 8-bit PCM as the byte << 8; 4-bit ADPCM (low nibble first) decoded
//!   as the manual has it: a change of step >> 3, + step >> 2 with L1, + step >> 1 with
//!   L2, + step with L3 (each rounded down, the sum held to 32767), signed by L4, the value
//!   held to 16 bits; step = step x {230, 230, 230, 230, 307, 409, 512, 614} >> 8 within
//!   127 to 24576, from 0 and 127 at the key on.
//! - Interpolation, in 20 bits (16 bits << 4): s(n) << 4 + ((s(n+1) - s(n)) x f >> 2), f the
//!   fraction's top 6 bits.
//! - The filter (off with LPOFF, `+0x28` bit 5, which Flycast names and the manual does not):
//!   APPROXIMATE ([`Filter`]). A two-pole low pass that inverts the signal, its state kept
//!   across key ons. `hil/tests/slot_filter`'s impulses fit a state-variable filter with
//!   f from FLV as a float (FLV >> 9 the exponent) and a damping per Q that matches the
//!   manual's dB table: to rounding up to FLV 0x1900, within about 1% of full scale above.
//!   The console's arithmetic is not found (a third-order recursion fits it better), and
//!   neither the manual (`refs/docs/aica_e`: a response sketch and a rough FLV chart) nor
//!   Corlett's notes (whose f and q do not fit) give it.
//! - The filter envelope: NOT MEASURED. The manual's: FLV0 at the key on, to FLV1 at FAR,
//!   to FLV2 at FD1R, to FLV3 at FD2R, and from a key off to FLV4 at FRR, rates and timing
//!   as the amplitude envelope's; here moved by [`eg_increment`]'s steps.
//! - The LFO ([`Lfo`], `hil/tests/slot_lfo`, every experiment fitted exactly): free running
//!   in every slot, key ons or not; see there.
//! - Attenuation (off with VOFF, `+0x28` bit 6): a = EG level + 4 x TL + the amplitude
//!   LFO's; the 16-bit sample
//!   is scaled by (127 - (a & 63)) / 128 and shifted right a >> 6, rounding down each time
//!   (every TL measured; EG levels from the release traces).
//! - The send to the DSP: IMXL 15 is unity, each step down 3 dB as alternately x 3/4 and
//!   a halving, on the 20-bit value; added into MIXS[ISEL].
//!
//! # Loops
//!
//! When a step finds the position at or past LEA it sets LP; with LPCTL it goes on from
//! LSA plus what it was past; without, the step outputs 0 with CA at LEA, and the slot
//! then stops (CA 0, the envelope as it was).
//!
//! ADPCM (`hil/tests/slot_adpcm`): with PCMS 2 the decoder goes back at a loop to its state
//! on first reaching LSA. PCMS 3, which the manual calls "use prohibited" and the boot ROM
//! streams its sound in, is ADPCM whose decoder is never put back and works in whole
//! 16-bit words: from the nibble before LEA it decodes on to the end of LEA's word, then
//! from the start of LSA's word up to LSA, and plays on from LSA.
//!
//! # The envelope (`hil/tests/slot_eg`: 172 traces, every rate, matched step for step)
//!
//! A level of 13 bits, 0 loudest. A state's rate field r gives the effective rate
//! R = min(63, 2r + max(0, 2(KRS + OCT) + FNS bit 9)), the manual's formula (KRS 0-3
//! measured; 0xF, "scaling off", is taken as the manual says), and r = 0 holds the level.
//! The envelope moves on even samples (the timers' count n), its counter at (n - 2) / 2
//! ([`eg_increment`]: below R 48 the YM2612's shifts and 8-step patterns, from R 48 one
//! step of 1, 2, 4 or 8 every time, doubled on some of every four).
//!
//! - Key on: attack from 0x280 (at R 63 the level is 0 at once). An attack step takes
//!   (level >> (5 - log2 step)) + 1 off; at 0 the next sample is decay 1.
//! - Decay 1 adds its steps; the sample after the level reaches DL << 5 is decay 2, which
//!   adds D2R's. A key off is release, adding RR's. LPSLNK: an attack is decay 1 once the
//!   position has passed LSA.
//! - Once a decay or release reaches 0x3C0 the next sample sets 0x1FFF, and the slot
//!   stops (CA 0).
//! - A sample steps with the state it began in, and what it began with (the level, a key
//!   off) decides the state it ends in.

/// The YM2612's patterns for rates below 48, and which of every four steps are doubled
/// from 48 (`hil/tests/slot_eg`).
const SLOW: [[u8; 8]; 4] = [[0, 1, 0, 1, 0, 1, 0, 1], [0, 1, 0, 1, 1, 1, 0, 1], [0, 1, 1, 1, 0, 1, 1, 1], [0, 1, 1, 1, 1, 1, 1, 1]];
const DOUBLED: [[u8; 4]; 4] = [[0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 1, 0], [1, 1, 1, 0]];

/// The envelope's step at sample `n` (the timers' count) for effective rate `r`.
pub fn eg_increment(r: u32, n: u64) -> u32 {
    if r < 2 || n & 1 != 0 {
        return 0;
    }
    let cnt = n.wrapping_sub(2) >> 1;
    if r < 48 {
        let sh = 11 - r / 4;
        if cnt & ((1 << sh) - 1) != 0 {
            return 0;
        }
        SLOW[(r & 3) as usize][(cnt >> sh & 7) as usize] as u32
    } else if r < 60 {
        (1 << ((r - 48) >> 2)) << DOUBLED[(r & 3) as usize][(cnt & 3) as usize]
    } else {
        8
    }
}

/// The slot filter, APPROXIMATE (see the module's notes): a state-variable low pass whose
/// output is the negated low-pass state.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
pub struct Filter {
    band: f64,
    low: f64,
}

impl Filter {
    /// f for FLV: a float with FLV >> 9 the exponent and 1.(FLV & 0x1FF) the mantissa
    /// (the console's first output after an impulse is -f^2 x for every FLV measured).
    pub fn cutoff(flv: u16) -> f64 {
        let e = (flv >> 9) as i32;
        let m = ((flv & 0x1FF) | 0x200) as f64 / 1024.0;
        m * 2f64.powi(e - 15)
    }

    /// The damping for Q: 1 at Q 4 (0 dB), 1/2 every 8 steps up (the manual's 6 dB),
    /// in sixteenths between, and 1 + 1/8 a step below 4: the fits to the console's
    /// impulses (Q 0 1.5, 8 0.75, 16 0.375, 31 0.1016).
    pub fn damping(q: u16) -> f64 {
        let k = q as i32 - 4;
        if k < 0 {
            1.0 - k as f64 / 8.0
        } else {
            2f64.powi(-(k >> 3)) * (1.0 - (k & 7) as f64 / 16.0)
        }
    }

    /// One sample (20 bits) through the filter at level `flv` and resonance `q`.
    pub fn step(&mut self, x: i32, flv: u16, q: u16) -> i32 {
        let f = Self::cutoff(flv);
        self.band += f * (x as f64 - self.low - Self::damping(q) * self.band);
        self.low += f * self.band;
        // The states stay finite whatever the registers say.
        self.band = self.band.clamp(-(1 << 24) as f64, (1 << 24) as f64);
        self.low = self.low.clamp(-(1 << 24) as f64, (1 << 24) as f64);
        (-self.low.round() as i64).clamp(-(1 << 19), (1 << 19) - 1) as i32
    }
}

/// The level at which a decay or release ends.
const EG_END: u16 = 0x3C0;

/// Clocks into a sample at which a slot's monitor values change (8 x its number).
pub const TURN: u64 = 8;

/// The envelope's states, as the monitor's SGC shows them.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sgc {
    Attack = 0,
    Decay1 = 1,
    Decay2 = 2,
    Release = 3,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
pub struct Slot {
    /// The sound RAM word this sample's step fetched, if it fetched one: the DSP's ring-read
    /// latch takes it (hil/tests/dsp_slotfetch; see `aica::dsp::Dsp::fetches`).
    pub fetched: Option<u16>,
    /// Whether this sample's step read sound RAM (PCM every sample, ADPCM a byte each two
    /// nibbles), booking the slot's window (`aica::chip`, `hil/tests/arm_contend`).
    pub bus: bool,
    /// Keyed on (a key off ends it), and still stepping through its data.
    keyed: bool,
    playing: bool,
    /// The step just taken is the key on's; a key off waits for the next step's end.
    fresh: bool,
    releasing: bool,
    /// Position: samples from SA << [`FRAC`], and CA: the whole position the last step output.
    pos: u64,
    ca: u16,
    /// ADPCM: the decoder's value and step, the next nibble to decode, and the values at
    /// the whole position and the one after.
    adpcm: (i32, i32),
    decoded: u64,
    at: (i32, i32),
    /// The decoder as it was on reaching LSA (value and step, and `at`), restored at a loop.
    at_lsa: ((i32, i32), (i32, i32)),
    /// The decoder as it was after the nibble before LEA, which PCMS 3 goes on from.
    at_lea: ((i32, i32), (i32, i32)),
    pub lfo: Lfo,
    /// ADPCM noise: the word its nibbles come from, and the noise the slot saw last step.
    noise_word: u16,
    noise_prev: u8,
    pub sgc: Sgc,
    /// EG level, 13 bits (0 loudest).
    pub level: u16,
    pub lp: bool,
    /// The filter: its envelope's level and stage (0-3: to FLV1..FLV4), and its state.
    pub flevel: u16,
    pub fstage: u8,
    pub filter: Filter,
    /// The monitor: CA and the EG word of the last step and of the one before (shown until
    /// the slot's turn in the current sample).
    pub shown: [(u16, u16); 2],
}

impl Default for Slot {
    fn default() -> Self {
        Slot {
            fetched: None,
            bus: false,
            keyed: false,
            playing: false,
            fresh: false,
            releasing: false,
            pos: 0,
            ca: 0,
            adpcm: (0, 127),
            decoded: 0,
            at: (0, 0),
            at_lsa: ((0, 127), (0, 0)),
            at_lea: ((0, 127), (0, 0)),
            lfo: Lfo::default(),
            noise_word: 0,
            noise_prev: 0,
            sgc: Sgc::Release,
            level: 0x1FFF,
            lp: false,
            flevel: 0x1FFF,
            fstage: 3,
            filter: Filter::default(),
            shown: [(0, 0x7FFF); 2],
        }
    }
}

/// A slot's registers (`+0x00`-`+0x44`), as stored.
pub struct Regs<'a>(pub &'a [u16]);

impl Regs<'_> {
    fn r(&self, off: usize) -> u16 {
        self.0[off / 4]
    }
    fn ssctl(&self) -> bool {
        self.r(0) & 0x0400 != 0
    }
    fn lpctl(&self) -> bool {
        self.r(0) & 0x0200 != 0
    }
    fn pcms(&self) -> u16 {
        self.r(0) >> 7 & 3
    }
    fn sa(&self) -> u32 {
        (self.r(0) as u32 & 0x7F) << 16 | self.r(4) as u32
    }
    fn lsa(&self) -> u64 {
        self.r(8) as u64
    }
    fn lea(&self) -> u64 {
        self.r(0xC) as u64
    }
    fn ar(&self) -> u16 {
        self.r(0x10) & 0x1F
    }
    fn d1r(&self) -> u16 {
        self.r(0x10) >> 6 & 0x1F
    }
    fn d2r(&self) -> u16 {
        self.r(0x10) >> 11 & 0x1F
    }
    fn rr(&self) -> u16 {
        self.r(0x14) & 0x1F
    }
    fn dl(&self) -> u16 {
        self.r(0x14) >> 5 & 0x1F
    }
    fn krs(&self) -> u16 {
        self.r(0x14) >> 10 & 0xF
    }
    fn lpslnk(&self) -> bool {
        self.r(0x14) & 0x4000 != 0
    }
    /// The effective rate for rate field `rate`.
    fn rate(&self, rate: u16) -> u32 {
        if rate == 0 {
            return 0;
        }
        let ks = if self.krs() == 0xF {
            0
        } else {
            (2 * (self.krs() as i32 + self.oct()) + (self.r(0x18) >> 9 & 1) as i32).max(0)
        };
        (2 * rate as u32 + ks as u32).min(63)
    }
    fn oct(&self) -> i32 {
        ((self.r(0x18) >> 11 & 0xF) as i32 ^ 8) - 8
    }
    fn fns(&self) -> u64 {
        (self.r(0x18) & 0x3FF) as u64
    }
    fn lfore(&self) -> bool {
        self.r(0x1C) & 0x8000 != 0
    }
    fn lfof(&self) -> u16 {
        self.r(0x1C) >> 10 & 0x1F
    }
    fn plfows(&self) -> u16 {
        self.r(0x1C) >> 8 & 3
    }
    fn plfos(&self) -> u16 {
        self.r(0x1C) >> 5 & 7
    }
    fn alfows(&self) -> u16 {
        self.r(0x1C) >> 3 & 3
    }
    fn alfos(&self) -> u16 {
        self.r(0x1C) & 7
    }
    fn isel(&self) -> usize {
        (self.r(0x20) & 0xF) as usize
    }
    fn imxl(&self) -> u16 {
        self.r(0x20) >> 4 & 0xF
    }
    fn disdl(&self) -> u16 {
        self.r(0x24) >> 8 & 0xF
    }
    fn dipan(&self) -> u16 {
        self.r(0x24) & 0x1F
    }
    fn tl(&self) -> u16 {
        self.r(0x28) >> 8
    }
    fn lpoff(&self) -> bool {
        self.r(0x28) & 0x20 != 0
    }
    fn q(&self) -> u16 {
        self.r(0x28) & 0x1F
    }
    /// FLV0-FLV4.
    fn flv(&self, i: usize) -> u16 {
        self.r(0x2C + 4 * i) & 0x1FFF
    }
    fn far(&self) -> u16 {
        self.r(0x40) >> 8 & 0x1F
    }
    fn fd1r(&self) -> u16 {
        self.r(0x40) & 0x1F
    }
    fn fd2r(&self) -> u16 {
        self.r(0x44) >> 8 & 0x1F
    }
    fn frr(&self) -> u16 {
        self.r(0x44) & 0x1F
    }
    fn voff(&self) -> bool {
        self.r(0x28) & 0x40 != 0
    }
}

/// Fraction bits of a slot's position: enough that every OCT keeps all of 1024 + FNS
/// (`hil/tests/slot_trace`: at OCT -3 FNS 0x123 the position kept the three bits a 10-bit
/// fraction would drop).
pub const FRAC: u32 = 18;

/// The step's position increment, samples << [`FRAC`], with the pitch LFO's value `s`
/// (`Lfo::pitch`) at depth PLFOS: (1024 + FNS) moved by (1024 + FNS) x s >> (17 - PLFOS),
/// then shifted by OCT (`hil/tests/slot_lfo`).
fn increment(r: &Regs, s: i32) -> u64 {
    let base = 1024 + r.fns() as i64;
    let d = r.plfos() as i64;
    let base = if d == 0 { base } else { base + (base * s as i64 >> (17 - d)) };
    (base as u64) << (r.oct() + 8)
}

/// Samples between LFO steps for each LFOF, all 32 measured (`hil/tests/slot_lfo`):
/// (128 >> (LFOF >> 2)) * (8 - (LFOF & 3)) - 4. (The manual's frequencies, 44100 / 256 /
/// Hz, do not fit them.)
const LFO_STEP: [u16; 32] =
    [1020, 892, 764, 636, 508, 444, 380, 316, 252, 220, 188, 156, 124, 108, 92, 76, 60, 52, 44, 36, 28, 24, 20, 16, 12, 10, 8, 6, 4, 3, 2, 1];

/// A slot's LFO (`hil/tests/slot_lfo`): an 8-bit phase p stepped each time a countdown
/// runs out, the countdown then loaded with the step for LFOF as it is then (a change of
/// LFOF waits for the count in hand: 1020 samples after LFOF 0). LFORE holds p at 0 (the
/// countdown runs on). Nothing else resets it, key ons included.
///
/// - Amplitude: a 7-bit w (saw p >> 1; square 0 or 127; triangle 0 to 127 and back; noise
///   7 bits of the noise generator each sample), adding (w << ALFOS) >> 6 to the
///   attenuation (ALFOS 7: up to 254, 12 dB, where the manual says 24).
/// - Pitch: a signed byte with bit 0 clear (saw p as signed; square 127 or -128; triangle
///   0 up to 127, down to -128, back to 0; noise the amplitude noise's w as 2w - 128), see
///   [`increment`].
///
/// Which 7 bits of the noise generator the LFO's noise takes, against the slot noise's
/// byte, is not measured (any choice is the same up to the generator's phase).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
pub struct Lfo {
    pub phase: u8,
    pub count: u16,
    /// The pitch value of the sample before, which this sample's step uses: the pitch LFO
    /// acts a sample after the amplitude LFO (`hil/tests/slot_lfo`: with both on, the
    /// amplitude's phase is one ahead; alone, their fitted phases differ by one too).
    pub held: i32,
}

impl Lfo {
    /// The amplitude LFO's attenuation this sample.
    fn amplitude(&self, r: &Regs, noise: u8) -> u32 {
        let k = r.alfos();
        if k == 0 {
            return 0;
        }
        let p = self.phase as u32;
        let w = match r.alfows() {
            0 => p >> 1,
            1 => if p < 128 { 0 } else { 127 },
            2 => if p < 128 { p } else { 255 - p },
            _ => noise as u32 & 0x7F,
        };
        (w << k) >> 6
    }

    /// The pitch LFO's value this sample.
    fn pitch(&self, r: &Regs, noise: u8) -> i32 {
        let p = self.phase as i32;
        let s = match r.plfows() {
            0 => p as u8 as i8 as i32,
            1 => if p < 128 { 127 } else { -128 },
            2 => (if p < 64 { 2 * p } else if p < 192 { 255 - 2 * p } else { 2 * p - 512 }).clamp(-128, 127),
            // The amplitude noise's 7 bits, signed: one generator state fits both.
            _ => ((noise as i32 & 0x7F) << 1) - 128,
        };
        s & !1
    }

    /// The end of a sample: the countdown, and LFORE.
    fn step(&mut self, r: &Regs) {
        if self.count == 0 {
            self.phase = self.phase.wrapping_add(1);
            self.count = LFO_STEP[r.lfof() as usize] - 1;
        } else {
            self.count -= 1;
        }
        if r.lfore() {
            self.phase = 0;
        }
    }
}

/// Yamaha ADPCM: the next value and step from a nibble.
pub fn adpcm(x: i32, step: i32, nib: u8) -> (i32, i32) {
    const SCALE: [i32; 8] = [230, 230, 230, 230, 307, 409, 512, 614];
    // The manual's (L3 + L2/2 + L1/4 + 1/8) x step, term by term, each rounded down, the
    // sum held to 15 bits (hil/tests/slot_trace: a sum of 39936 moved the value 32767).
    let mag = ((step >> 3)
        + if nib & 1 != 0 { step >> 2 } else { 0 }
        + if nib & 2 != 0 { step >> 1 } else { 0 }
        + if nib & 4 != 0 { step } else { 0 })
    .min(32767);
    let x = if nib & 8 != 0 { x - mag } else { x + mag };
    (x.clamp(-32768, 32767), (step * SCALE[(nib & 7) as usize] >> 8).clamp(127, 24576))
}

/// The 16-bit sample scaled by attenuation `a` (EG units: TL is 4).
pub fn attenuate(v: i32, a: u32) -> i32 {
    let m = 127 - (a & 63) as i32;
    let shift = (a >> 6).min(31);
    (v * m >> 7) >> shift
}

/// The 20-bit value at send level `l` (IMXL).
pub fn send(v: i32, l: u16) -> i32 {
    match l {
        0 => 0,
        l if l & 1 == 1 => v >> ((15 - l) / 2),
        l => (v * 3 >> 2) >> ((14 - l) / 2),
    }
}

/// A send at level code `l` placed by pan code `p`, as (left, right): NOT MEASURED, the
/// manual's table (`refs/docs/aica_e`: 0x00-0x0F turn the left down 3 dB a step, 0x10-0x1F
/// the right, 0x0F and 0x1F off), the steps taken as [`send`]'s.
pub fn pan(v: i32, p: u16) -> (i32, i32) {
    let side = send(v, 15 - (p & 0xF).min(15));
    let side = if p & 0xF == 0xF { 0 } else { side };
    if p & 0x10 == 0 { (side, v) } else { (v, side) }
}

/// The 64 slots and what links them to the chip's sample clock.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Slots {
    #[serde(with = "crate::state::arr")]
    pub slot: [Slot; 64],
    /// Key events written during this sample, and those latched at the last edge (act in
    /// the next step): KYONB per slot when KYONEX was written.
    written: Option<u64>,
    latched: Option<u64>,
    /// MIXS being summed in this step.
    acc: [i32; 16],
    /// This sample's direct outputs to the DAC, 20-bit units: through DISDL and DIPAN
    /// (left, right), and through DISDL alone (MONO ignores the pans). NOT MEASURED.
    pub direct: [i32; 2],
    pub direct_mono: i32,
    /// The noise generator (SSCTL): a 17-bit LFSR, x^17 + x^5 + 1, stepped once a slot
    /// (64 times a sample); a slot's noise is its low 8 bits (`hil/tests/slot_adpcm`: every
    /// bit of the console's noise has linear complexity 17, bit k bit 0's sequence k steps
    /// on). Its state at power-on is not known.
    pub noise: u32,
}

impl Default for Slots {
    fn default() -> Self {
        Slots { slot: [Slot::default(); 64], written: None, latched: None, acc: [0; 16], direct: [0; 2], direct_mono: 0, noise: 1 }
    }
}

impl Slots {
    /// KYONEX: every slot's KYONB, `regs` the register words.
    pub fn key_execute(&mut self, regs: &[u16]) {
        let mut on = 0u64;
        for s in 0..64 {
            if regs[s * 32] & 0x4000 != 0 {
                on |= 1 << s;
            }
        }
        self.written = Some(on);
    }

    /// A sample edge: the step's MIXS sums (20 bits, wrapped) to show, then the next step.
    pub fn edge(&mut self, n: u64, regs: &[u16], ram: &[u8], refused: &mut Vec<&'static str>) -> [i32; 16] {
        let mixs = self.acc.map(|v| (v << 12) >> 12);
        self.acc = [0; 16];
        self.direct = [0; 2];
        self.direct_mono = 0;
        if let Some(on) = self.latched.take() {
            for s in 0..64 {
                let r = Regs(&regs[s * 32..s * 32 + 32]);
                let sl = &mut self.slot[s];
                let want = on >> s & 1 != 0;
                if want && !sl.keyed {
                    sl.keyed = true;
                    sl.playing = true;
                    sl.fresh = true;
                    sl.releasing = false;
                    sl.pos = 0;
                    sl.adpcm = (0, 127);
                    sl.decoded = 0;
                    sl.sgc = Sgc::Attack;
                    sl.level = if r.rate(r.ar()) >= 63 { 0 } else { 0x280 };
                    sl.flevel = r.flv(0);
                    sl.fstage = 0;
                } else if !want && sl.keyed {
                    sl.keyed = false;
                    sl.releasing = true;
                    sl.fstage = 3;
                }
            }
        }
        self.latched = self.written.take();
        for s in 0..64 {
            let r = Regs(&regs[s * 32..s * 32 + 32]);
            self.noise = (self.noise >> 1) | ((self.noise ^ self.noise >> 5) & 1) << 16;
            let v = self.step(s, n, &r, ram, refused);
            let noise = (self.noise & 0xFF) as u8;
            let lfo = &mut self.slot[s].lfo;
            lfo.held = lfo.pitch(&r, noise);
            lfo.step(&r);
            let sl = &mut self.slot[s];
            sl.shown[1] = sl.shown[0];
            sl.shown[0] = (sl.ca, (sl.lp as u16) << 15 | (sl.sgc as u16) << 13 | sl.level & 0x1FFF);
            if let Some(v) = v {
                self.acc[r.isel()] += send(v, r.imxl());
                let d = send(v, r.disdl());
                let (l, rt) = pan(d, r.dipan());
                self.direct[0] += l;
                self.direct[1] += rt;
                self.direct_mono += d;
            }
        }
        mixs
    }

    /// One slot's step: its output (20 bits) if it has one.
    fn step(&mut self, s: usize, n: u64, r: &Regs, ram: &[u8], refused: &mut Vec<&'static str>) -> Option<i32> {
        let noise = (self.noise & 0xFF) as u8;
        let sl = &mut self.slot[s];
        sl.fetched = None;
        sl.bus = false;
        let noise_prev = std::mem::replace(&mut sl.noise_prev, noise);
        // The envelope goes on in a keyed slot that has stopped (a decay that ended still
        // moves to decay 2: the first run's "D1R 31 DL 31").
        if !sl.playing && !sl.keyed {
            sl.pos = 0;
            sl.ca = 0;
            if r.ssctl() && r.pcms() < 2 {
                // Noise plays without a key on (hil/tests/slot_adpcm: from the sample
                // before it). Through the filter: not measured, left out.
                let v = (noise as i8 as i32) << 8;
                let a = sl.level as u32 + 4 * r.tl() as u32 + sl.lfo.amplitude(r, noise);
                let v = if r.voff() { v } else { attenuate(v, a) };
                return Some(v << 4);
            }
            return None;
        }
        if sl.fresh {
            sl.fresh = false;
        } else {
            // A sample steps with the state it began in; what it began with decides the
            // state it ends in (hil/tests/slot_eg: a key off shows release with the level
            // as it was, decay 2 can show decay 1's last step, and DL and the end can come
            // in one sample).
            let (s0, l0) = (sl.sgc, sl.level);
            let field = match s0 {
                Sgc::Attack => r.ar(),
                Sgc::Decay1 => r.d1r(),
                Sgc::Decay2 => r.d2r(),
                Sgc::Release => r.rr(),
            };
            let inc = eg_increment(r.rate(field), n);
            if inc != 0 && l0 != 0x1FFF {
                if s0 == Sgc::Attack {
                    if l0 != 0 {
                        let shift = 5 - (32 - inc.leading_zeros());
                        sl.level -= (sl.level >> shift) + 1;
                    }
                } else {
                    sl.level = (sl.level + inc as u16).min(0x1FFF);
                }
            }
            if sl.releasing {
                sl.releasing = false;
                sl.sgc = Sgc::Release;
            } else if s0 == Sgc::Attack && (l0 == 0 || (r.lpslnk() && sl.pos >> FRAC > r.lsa())) {
                sl.sgc = Sgc::Decay1;
            } else if s0 == Sgc::Decay1 && l0 >= r.dl() << 5 {
                sl.sgc = Sgc::Decay2;
            }
            if s0 != Sgc::Attack && l0 >= EG_END && l0 != 0x1FFF {
                // The end of a decay or release: silent, and the slot stops.
                sl.level = 0x1FFF;
                sl.playing = false;
            }
        }
        if !sl.playing {
            sl.ca = 0;
            return None;
        }
        // The loop end.
        let lea = r.lea();
        if sl.pos >> FRAC >= lea {
            sl.lp = true;
            if r.lpctl() {
                let back = (lea - r.lsa()) << FRAC;
                sl.pos -= back;
                if r.pcms() == 2 {
                    // The decoder goes back to its state at LSA (hil/tests/slot_adpcm).
                    (sl.adpcm, sl.at) = sl.at_lsa;
                } else if r.pcms() == 3 {
                    // A stream: the decoder is never put back, and it decodes whole 16-bit
                    // words. From the nibble before LEA it runs on to the end of LEA's word,
                    // then from the start of LSA's word up to LSA (hil/tests/slot_adpcm: every
                    // loop of the "PCMS 3" and "small" experiments, nibble for nibble).
                    (sl.adpcm, sl.at) = sl.at_lea;
                    let lsa = r.lsa();
                    for i in (lea..lea.next_multiple_of(4)).chain(lsa & !3..lsa) {
                        let nib = ram[(r.sa() as usize + i as usize / 2) & (ram.len() - 1)] >> (4 * (i & 1)) & 0xF;
                        sl.adpcm = adpcm(sl.adpcm.0, sl.adpcm.1, nib);
                        sl.at = (sl.at.1, sl.adpcm.0);
                    }
                }
                if r.pcms() >= 2 {
                    sl.decoded = r.lsa();
                }
            } else {
                sl.playing = false;
                sl.ca = lea as u16;
                return Some(0);
            }
        }
        let whole = sl.pos >> FRAC;
        sl.ca = whole as u16;
        let (s0, s1) = Self::samples(sl, r, ram, whole, (noise_prev, noise));
        let f = (sl.pos >> (FRAC - 6) & 0x3F) as i32;
        let mut v = (s0 << 4) + ((s1 - s0) * f >> 2);
        // The filter envelope moves whether the filter is on or not.
        let (field, target) = match sl.fstage {
            0 => (r.far(), r.flv(1)),
            1 => (r.fd1r(), r.flv(2)),
            2 => (r.fd2r(), r.flv(3)),
            _ => (r.frr(), r.flv(4)),
        };
        let inc = eg_increment(r.rate(field), n) as u16;
        if sl.flevel < target {
            sl.flevel = (sl.flevel + inc).min(target);
        } else if sl.flevel > target {
            sl.flevel = sl.flevel.saturating_sub(inc).max(target);
        }
        if sl.flevel == target && sl.fstage < 2 {
            sl.fstage += 1;
        }
        if !r.lpoff() {
            refused.push("slot filter (approximate)");
            v = sl.filter.step(v, sl.flevel, r.q());
        }
        if !r.voff() {
            v = attenuate(v >> 4, sl.level as u32 + 4 * r.tl() as u32 + sl.lfo.amplitude(r, noise)) << 4;
        }
        sl.pos += increment(r, sl.lfo.held);
        Some(v)
    }

    /// The samples at whole position `n` and the next.
    /// With SSCTL the noise replaces sound RAM's data: PCM's samples are its byte << 8, and
    /// ADPCM's nibbles come from that as a 16-bit word, one taken each 4 nibbles, low
    /// nibble first, the word the noise of the step before its first nibble plays
    /// (`hil/tests/slot_adpcm`). `noise`: last step's and this one's.
    fn samples(sl: &mut Slot, r: &Regs, ram: &[u8], n: u64, noise: (u8, u8)) -> (i32, i32) {
        let sa = r.sa() as usize;
        let mask = ram.len() - 1;
        if r.ssctl() && r.pcms() < 2 {
            let v = (noise.1 as i8 as i32) << 8;
            return (v, v);
        }
        // The word a step fetches (hil/tests/dsp_slotfetch: one a sample for PCM, one each
        // 4 nibbles for ADPCM). Which sample's word PCM fetches is not seen there: taken to be
        // the one entering the interpolation, n + 1 [inferred].
        let word = |a: usize| u16::from_le_bytes([ram[a & mask & !1], ram[((a & !1) + 1) & mask]]);
        match r.pcms() {
            0 => {
                let at = |i: u64| {
                    let a = (sa + 2 * i as usize) & mask;
                    i16::from_le_bytes([ram[a], ram[(a + 1) & mask]]) as i32
                };
                sl.fetched = Some(word(sa + 2 * (n + 1) as usize));
                sl.bus = true;
                (at(n), at(n + 1))
            }
            1 => {
                let at = |i: u64| (ram[(sa + i as usize) & mask] as i8 as i32) << 8;
                sl.fetched = Some(word(sa + (n + 1) as usize));
                sl.bus = true;
                (at(n), at(n + 1))
            }
            _ => {
                // Decode on to n + 1: `at` holds the values at decoded - 2 and decoded - 1.
                while sl.decoded < n + 2 {
                    if sl.decoded == r.lsa() {
                        sl.at_lsa = (sl.adpcm, sl.at);
                    }
                    let i = sl.decoded as usize;
                    let nib = if r.ssctl() {
                        if i & 3 == 0 {
                            // Nibble i plays in step i (OCT 0): the noise of step i - 1.
                            let b = if i as u64 > n { noise.1 } else { noise.0 };
                            sl.noise_word = (b as u16) << 8;
                        }
                        (sl.noise_word >> (4 * (i & 3)) & 0xF) as u8
                    } else {
                        if i & 3 == 0 {
                            sl.fetched = Some(word(sa + i / 2));
                        }
                        if i & 1 == 0 {
                            sl.bus = true;
                        }
                        ram[(sa + i / 2) & mask] >> (4 * (i & 1)) & 0xF
                    };
                    sl.adpcm = adpcm(sl.adpcm.0, sl.adpcm.1, nib);
                    sl.at = (sl.at.1, sl.adpcm.0);
                    sl.decoded += 1;
                    if sl.decoded == r.lea() {
                        sl.at_lea = (sl.adpcm, sl.at);
                    }
                }
                if sl.decoded == n + 2 { sl.at } else { (sl.at.1, sl.at.1) }
            }
        }
    }

    /// The monitor for slot `s` at `clock` clocks into the current sample: CA and the EG word.
    pub fn monitor(&self, s: usize, clock: u64) -> (u16, u16) {
        let sl = &self.slot[s];
        if clock >= TURN * s as u64 { sl.shown[0] } else { sl.shown[1] }
    }

    /// Reading the EG word clears LP.
    pub fn read_lp(&mut self, s: usize) {
        let sl = &mut self.slot[s];
        sl.lp = false;
        sl.shown[0].1 &= 0x7FFF;
        sl.shown[1].1 &= 0x7FFF;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_s_numbers() {
        // ADPCM: hil/tests/slot_trace's first three values from its random nibbles 0xC, 0xD, 0x3.
        let (x, st) = adpcm(0, 127, 0xC);
        assert_eq!((x, st), (-142, 152));
        let (x, st) = adpcm(x, st, 0xD);
        assert_eq!((x, st), (-351, 242));
        assert_eq!(adpcm(x, st, 0x3).0, -140);
        // TL (a = 4 TL) on 0x4000: 0, 1, 16, 160, 161, 162.
        for (tl, v) in [(0, 16256), (1, 15744), (16, 8128), (160, 15), (161, 15), (162, 14)] {
            assert_eq!(attenuate(0x4000, 4 * tl), v, "TL {tl}");
        }
        // IMXL on 0x3F800: 1, 2, 13, 14.
        for (l, v) in [(1, 2032), (2, 3048), (13, 130048), (14, 195072), (15, 260096)] {
            assert_eq!(send(260096, l), v, "IMXL {l}");
        }
    }

    #[test]
    fn pans_follow_the_manual_table() {
        let v = 0x40000;
        assert_eq!(pan(v, 0x00), (v, v), "centre");
        assert_eq!(pan(v, 0x01), (send(v, 14), v), "left down 3 dB");
        assert_eq!(pan(v, 0x0E), (send(v, 1), v), "left down 42 dB");
        assert_eq!(pan(v, 0x0F), (0, v), "left off");
        assert_eq!(pan(v, 0x10), (v, v), "centre again");
        assert_eq!(pan(v, 0x12), (v, send(v, 13)), "right down 6 dB");
        assert_eq!(pan(v, 0x1F), (v, 0), "right off");
    }
}
