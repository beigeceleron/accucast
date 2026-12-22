//! The Dreamcast's physical memory map as seen by the SH-4 (first
//! slice): plain storage behind each region, no device behaviour yet.
//!
//! [`Dreamcast`] implements [`crate::sh4::cache::PhysMem`], so
//! `CacheBus<Dreamcast>` is a CPU bus with the console's real address layout.
//! Addresses are the 29-bit physical addresses (`vaddr & 0x1FFF_FFFF`).
//!
//! | Physical range | Region |
//! |---|---|
//! | `0000_0000-001F_FFFF` | boot ROM, 2 MB, read-only |
//! | `0020_0000-0021_FFFF` | flash, 128 KB, programmed by its command protocol ([`crate::flash`]) |
//! | `005F_6900-005F_6957` | Holly interrupt registers ([`crate::holly`]) |
//! | `005F_6C00-005F_6CFF` | Maple bus controller ([`crate::maple`]) |
//! | `005F_80C8-005F_80DC`, `005F_810C` | sync pulse generator ([`crate::spg`]): timing registers, `SPG_STATUS` |
//! | `005F_6000-005F_9FFF` | rest of the Holly system block, PVR registers and palette: plain words for now |
//! | `0070_0000-0070_FFFF` | AICA registers, `0x8000` mirrored ([`crate::aica`], on its own host thread; the SH-4's path to them [`crate::aica::bus`]) |
//! | `0071_0000-0071_000B` | AICA real-time clock ([`crate::rtc`]) |
//! | `0080_0000-00FF_FFFF` | AICA sound RAM, 2 MB mirrored ([`crate::aica`]) |
//! | `0270_0000-02FF_FFFF` | the same G2 area again (`hil/tests/aica_regs`) |
//! | `005F_688C` | `SB_FFST`, the G2 FIFOs' status ([`crate::aica::bus`]) |
//! | `0400_0000-04FF_FFFF` | VRAM, 64-bit path, 8 MB mirrored |
//! | `0500_0000-05FF_FFFF` | VRAM, 32-bit (interleaved) path, 8 MB mirrored |
//! | `0C00_0000-0FFF_FFFF` | system RAM, 16 MB mirrored four times |
//! | `1000_0000-107F_FFFF`, `1200_0000-127F_FFFF` | TA FIFO, polygon path: 32-bit writes are captured in [`Dreamcast::ta_poly`] |
//! | `1080_0000-10FF_FFFF`, `1280_0000-12FF_FFFF` | TA FIFO, YUV converter path: captured in [`Dreamcast::ta_yuv`] |
//! | `005F_7C00-005F_7CFF` | PVR-DMA between system RAM and the PVR side ([`crate::pvr_dma`]) |
//! | `005F_6800-005F_6808` | CH2-DMA (`SB_C2DSTAT`, `SB_C2DLEN`, `SB_C2DST`): run by the SH-4's DMAC channel 2 ([`crate::sh4::dmac`]) |
//! | `1100_0000-11FF_FFFF` / `1300_0000-13FF_FFFF` | texture memory through the TA: the 64-bit VRAM path, or the 32-bit one when bit 0 of `SB_LMMODE0` / `SB_LMMODE1` is set (both 0 at boot; measured by dma_suite) |
//!
//! Everything else reads as zero and ignores writes; [`Dreamcast::unmapped`]
//! records the first few such accesses so a test can see them. The TA FIFO
//! only records the words written to it, in order, for the Tile Accelerator
//! parser (`accucast-pvr::ta`) to consume; nothing is parsed or placed in VRAM
//! here. Store Queue flushes (`PREF` into `E000_0000`) arrive as ordinary
//! 32-byte burst writes through [`PhysMem::write_line`], so they land in the
//! FIFO too. Of the DMA engines Maple's is here, and Holly's side of CH2-DMA:
//! writing 1 to `SB_C2DST` makes a request the SH-4's DMAC takes
//! ([`PhysMem::take_dreq`]); at its end `SB_C2DSTAT` has advanced by the length,
//! `SB_C2DLEN` and `SB_C2DST` are 0 and `ISTNRM` bit 19 is raised (dma_suite).
//!
//! Time: the machine loop calls [`PhysMem::advance`] with the CPU cycle count;
//! the SPG and the Maple DMA raise their `ISTNRM` bits from it. The boundaries above are from the Sega architecture manual
//! and are not yet checked against hardware.

use crate::holly::{self, Intc};
use crate::maple::{self, Maple};
use crate::pvr_regs as pvr;
use crate::spg::{Spg, SpgRegs};
use crate::sh4::cache::PhysMem;
use crate::vram::{VRAM_MASK, Vram, map32};

pub const BOOT_ROM_SIZE: usize = 2 << 20;
pub const FLASH_SIZE: usize = 128 << 10;
pub const RAM_SIZE: usize = 16 << 20;
pub const AICA_RAM_SIZE: usize = crate::aica::RAM_SIZE;
const HOLLY_BASE: u32 = 0x005F_6000;
const HOLLY_SIZE: usize = 0x4000;
const AICA_REG_BASE: u32 = 0x0070_0000;
/// The AICA's thread is told the time at least this often (SH-4 cycles: 164 microseconds
/// of the console's time), so that it works beside the CPU and a wait for it
/// ([`crate::aica::Aica::sync`]) is for the short rest only. A deadline as any device's:
/// where it falls changes nothing (tests/quiet_boundaries.rs).
const AICA_HINT: u64 = 1 << 15;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Why the console locked up. (An alias so that serde's derive, which reads the type as
/// written, does not take `'static` for a borrow of the state; `state::static_str_opt`
/// reads it.)
type LockReason = &'static str;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Dreamcast {
    /// A deadline every this many cycles besides the devices' own: for checking that
    /// nothing depends on how often the devices are told the time (tests).
    pub extra_deadline: Option<u64>,
    #[serde(skip)]
    pub rom: Vec<u8>,
    #[serde(with = "crate::state::bytes")]
    pub flash: Vec<u8>,
    /// The flash chip's command state, and whether its contents changed ([`crate::flash`]).
    pub flash_chip: crate::flash::Flash,
    #[serde(with = "crate::state::bytes")]
    pub ram: Vec<u8>,
    /// The AICA sound chip: its registers and sound RAM, on a host thread of its own.
    #[serde(skip)]
    pub aica: crate::aica::Aica,
    /// The SH-4's writes on their way to the AICA ([`crate::aica::bus`]).
    g2w: crate::aica::bus::WritePath,
    /// Writes the AICA has not taken yet, in order: sent to its thread once the clock
    /// reaches the cycle it takes each.
    aica_q: std::collections::VecDeque<AicaWrite>,
    /// The bus start of the access in progress ([`PhysMem::bus_start`]).
    bus_s: Option<u64>,
    /// Cycles the AICA held the read just made ([`PhysMem::read_held`]).
    read_hold: u64,
    /// A bus access that never ends, if one was made: the console has locked up.
    #[serde(with = "crate::state::static_str_opt")]
    locked_up: Option<LockReason>,
    #[serde(with = "crate::state::bytes")]
    pub holly: Vec<u8>,
    pub vram: Vram,
    /// Holly interrupt registers (`0x005F_6900-0x005F_6957`); devices raise interrupts here.
    pub intc: Intc,
    /// Words written to the TA polygon FIFO, in arrival order. A PVR on top of this map
    /// (`accucast_pvr::system::System`) takes them from here as they complete parameters.
    pub ta_poly: Vec<u32>,
    /// Words written to the TA YUV converter FIFO.
    pub ta_yuv: Vec<u32>,
    /// First accesses to unmapped addresses: (physical address, kind).
    pub unmapped: Vec<(u32, Access)>,
    pub spg: Spg,
    pub maple: Maple,
    pub rtc: crate::rtc::Rtc,
    /// The GD-ROM drive on G1 (empty until a disc is put in).
    pub gdrom: crate::gdrom::Gdrom,
    /// A Broadband Adapter in the expansion port.
    pub bba: Option<crate::bba::Bba>,
    /// The CPU's writes on their way to it.
    bba_posted: crate::bba::Posted,
    /// Where the picture goes, if anywhere ([`Dreamcast::show`]), and the last one.
    #[serde(skip)]
    display: Option<(Box<dyn crate::display::Display>, crate::display::Area)>,
    frame: crate::display::Frame,
    /// The first G1 DMA starts: (cycle, destination, length, bytes moved then), for diagnostics.
    pub g1_log: Vec<(u64, u32, u32, u32)>,
    /// When the G1 DMA in progress ends, and how many bytes it moves.
    g1_end: Option<(u64, u32)>,
    /// The G1 DMA in progress's course, for `SB_GDLEND` and `SB_GDSTARD` while it runs.
    #[serde(default)]
    g1_plan: crate::gdrom::DmaPlan,
    /// When each G2 DMA channel's transfer in progress ends.
    g2_end: [Option<u64>; 4],
    /// When the render in progress raises its done bits (`ISTNRM` 0-2: video, ISP, TSP).
    render_done: [Option<u64>; 3],
    /// PVR-DMA: the copy in progress and its RAM range ([`crate::pvr_dma`]).
    pub pd: crate::pvr_dma::PvrDma,
    /// G2 DMA starts: (cycle, channel, the channel's eight registers), the first 4096, for
    /// diagnostics; and starts with a trigger other than the CPU's, which are not modelled.
    pub g2_log: Vec<(u64, u32, [u32; 8])>,
    pub g2_refused: Vec<(u64, u32, [u32; 8])>,
    /// The current CPU cycle.
    now: u64,
    /// When the SPG or Maple next has something to do.
    deadline: u64,
    /// A CH2-DMA `SB_C2DST` started, for the SH-4's DMAC to take.
    ch2_req: Option<crate::sh4::dmac::Ch2Request>,
    /// Writes that went anywhere but RAM or VRAM ([`PhysMem::io_writes`]).
    io_writes: u64,
}

const SPG_STATUS: u32 = pvr::PVR_REG_BASE + pvr::SPG_STATUS;
pub const SB_C2DSTAT: u32 = 0x005F_6800;
pub const SB_C2DLEN: u32 = 0x005F_6804;
pub const SB_C2DST: u32 = 0x005F_6808;
pub const SB_LMMODE0: u32 = 0x005F_6884;
/// G2 DMA: four channels of eight registers from here (`0x20` apart): the G2 bus address,
/// the system RAM address, the length (bit 31: clear the enable at the end), the direction
/// (0: system RAM to G2), the trigger, enable, start/status and suspend.
pub const SB_G2_BASE: u32 = 0x005F_7800;
pub mod g2 {
    pub const STAG: u32 = 0x00;
    pub const STAR: u32 = 0x04;
    pub const LEN: u32 = 0x08;
    pub const DIR: u32 = 0x0C;
    pub const TSEL: u32 = 0x10;
    pub const EN: u32 = 0x14;
    pub const ST: u32 = 0x18;
}
/// `PT_ALPHA_REF` at power-on (the manual).
pub const PT_ALPHA_REF_RESET: u32 = 0xFF;
/// G2's timeouts for the DS# and TR# handshakes, in G2 clocks (8 CPU cycles): an SH-4
/// access to a G2 device that waits longer is cut off and sets `SB_ISTERR` bit 27. 0x3FF at
/// power-on (the manual); the boot ROM leaves 0x1B and 0x271 (`hil/tests/aica_dma`, read
/// after KOS started: neither KOS nor dcload-ip writes them).
pub const SB_G2DSTO: u32 = 0x005F_7890;
pub const SB_G2TRTO: u32 = 0x005F_7894;
pub const G2_TIMEOUTS_AT_BOOT: (u32, u32) = (0x1B, 0x271);
/// The system bus revision: read-only, 0x10 on the HIL console (`hil/tests/sb_regs`,
/// 2026-12-02). Games check it before they start (Jet Grind Radio halts below 0x0A).
pub const SB_SBREV: u32 = 0x005F_689C;
const SBREV: u32 = 0x10;
/// G1 DMA (GD-ROM to system RAM): start address, length, direction, enable, start/status,
/// and the address and length reached.
pub const SB_GDSTAR: u32 = 0x005F_7404;
pub const SB_GDLEN: u32 = 0x005F_7408;
pub const SB_GDEN: u32 = 0x005F_7414;
pub const SB_GDST: u32 = 0x005F_7418;
pub const SB_GDSTARD: u32 = 0x005F_74F4;
pub const SB_GDLEND: u32 = 0x005F_74F8;
pub const SB_LMMODE1: u32 = 0x005F_6888;
const MDST: u32 = maple::BASE + maple::MDST;

/// System RAM as the Maple DMA sees it.
struct RamPort<'a>(&'a mut [u8]);

impl maple::Ram for RamPort<'_> {
    fn read32(&mut self, a: u32) -> u32 {
        let o = (a as usize) & (RAM_SIZE - 4);
        u32::from_le_bytes(self.0[o..o + 4].try_into().unwrap())
    }
    fn write32(&mut self, a: u32, v: u32) {
        if (0x0C00_0000..0x1000_0000).contains(&(a & 0x1FFF_FFFF)) {
            let o = (a as usize) & (RAM_SIZE - 4);
            self.0[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
}

impl Default for Dreamcast {
    fn default() -> Self {
        Self::new()
    }
}

/// A write on its way to the AICA: the cycle it takes it, and what.
#[derive(serde::Serialize, serde::Deserialize)]
enum AicaWrite {
    Word { at: u64, space: crate::aica::Space, off: u32, size: u8, v: u32 },
    Line { at: u64, off: u32, data: [u8; crate::sh4::cache::LINE] },
}

impl AicaWrite {
    fn at(&self) -> u64 {
        match *self {
            AicaWrite::Word { at, .. } | AicaWrite::Line { at, .. } => at,
        }
    }
}

/// `SB_FFST`: the G2 FIFOs' status.
pub const SB_FFST: u32 = 0x005F_688C;

/// Where a physical byte lives.
#[derive(serde::Serialize, serde::Deserialize)]
enum Loc {
    Rom(usize),
    Flash(usize),
    Holly(usize),
    /// Offset from the GD-ROM drive's register block.
    Gdrom(u32),
    /// Offset in the expansion area, with a Broadband Adapter in it.
    Bba(u32),
    /// Offset from the first interrupt register.
    Intc(u32),
    TaPoly,
    TaYuv,
    AicaReg(usize),
    /// Offset from the real-time clock's first register.
    Rtc(u32),
    AicaRam(usize),
    Ram(usize),
    /// Offset in the physical (64-bit path) VRAM layout.
    Vram(usize),
    None,
}

impl Dreamcast {
    pub fn new() -> Self {
        let mut d = Self {
            rom: vec![0; BOOT_ROM_SIZE],
            flash: vec![0; FLASH_SIZE],
            flash_chip: Default::default(),
            ram: vec![0; RAM_SIZE],
            aica: crate::aica::Aica::new(),
            g2w: crate::aica::bus::WritePath::new(),
            aica_q: Default::default(),
            bus_s: None,
            read_hold: 0,
            locked_up: None,
            holly: vec![0; HOLLY_SIZE],
            vram: Vram::new(),
            intc: Intc::new(),
            ta_poly: Vec::new(),
            ta_yuv: Vec::new(),
            unmapped: Vec::new(),
            spg: Spg::new(SpgRegs::RESET),
            maple: Maple::new(),
            rtc: crate::rtc::Rtc::from_host(),
            gdrom: crate::gdrom::Gdrom::new(None),
            bba: None,
            bba_posted: Default::default(),
            display: None,
            frame: Default::default(),
            g1_log: Vec::new(),
            g1_end: None,
            g1_plan: Default::default(),
            g2_end: [None; 4],
            render_done: [None; 3],
            pd: crate::pvr_dma::PvrDma::new(),
            g2_log: Vec::new(),
            g2_refused: Vec::new(),
            now: 0,
            deadline: 0,
            extra_deadline: None,
            io_writes: 0,
            ch2_req: None,
        };
        let r = SpgRegs::RESET;
        for (off, v) in [
            (pvr::SPG_HBLANK_INT, r.hblank_int),
            (pvr::SPG_VBLANK_INT, r.vblank_int),
            (pvr::SPG_LOAD, r.load),
            (pvr::SPG_VBLANK, r.vblank),
            (pvr::SPG_HBLANK, r.hblank),
            (pvr::SPG_WIDTH, r.width),
        ] {
            d.set_holly32(pvr::PVR_REG_BASE + off, v);
        }
        // PT_ALPHA_REF is 0xFF at power-on (the manual's default). Nothing in the boot
        // ROM, dcload-ip or KOS writes it: every console fixture captured by a program
        // that does not set it reads 0xFF (tri_textured, shading, ...), and Jet Grind
        // Radio never writes it, so its punch-through trees cut out only with it.
        d.set_holly32(pvr::PVR_REG_BASE + pvr::PT_ALPHA_REF, PT_ALPHA_REF_RESET);
        // Read-only registers' values, for 8- and 16-bit reads too.
        d.set_holly32(SB_SBREV, SBREV);
        d.set_holly32(SB_G2DSTO, 0x3FF);
        d.set_holly32(SB_G2TRTO, 0x3FF);
        d.reschedule();
        d
    }

    /// A Holly register (`a` its physical address), as stored.
    pub fn holly32(&self, a: u32) -> u32 {
        let o = (a - HOLLY_BASE) as usize;
        u32::from_le_bytes(self.holly[o..o + 4].try_into().unwrap())
    }

    /// Set a Holly register's stored value (no write's side effects).
    pub fn set_holly32(&mut self, a: u32, v: u32) {
        let o = (a - HOLLY_BASE) as usize;
        self.holly[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn spg_regs(&self) -> SpgRegs {
        let r = |off| self.holly32(pvr::PVR_REG_BASE + off);
        SpgRegs {
            hblank_int: r(pvr::SPG_HBLANK_INT),
            vblank_int: r(pvr::SPG_VBLANK_INT),
            control: r(pvr::SPG_CONTROL),
            load: r(pvr::SPG_LOAD),
            vblank: r(pvr::SPG_VBLANK),
            fb_r_ctrl: r(pvr::FB_R_CTRL),
            hblank: r(pvr::SPG_HBLANK),
            width: r(pvr::SPG_WIDTH),
        }
    }

    /// The devices' events up to cycle `now` (a deadline has passed, a device's or the
    /// [`AICA_HINT`]'s).
    #[inline(never)]
    fn run_devices(&mut self, now: u64) {
        let bits = self.spg.advance(now);
        if bits & crate::spg::FIELD_END != 0 {
            self.field_ended(now);
        }
        for b in 0..31 {
            if bits & (1 << b) != 0 {
                self.intc.raise_normal(b);
            }
        }
        if bits & crate::spg::VBLANK_OUT != 0 && self.holly32(maple::BASE + maple::MDTSEL) & 1 != 0 {
            self.maple_start();
        }
        if self.maple.advance(&mut RamPort(&mut self.ram), now) {
            self.intc.raise_normal(maple::DMA_END);
        }
        self.gdrom.advance(now);
        if self.g1_end.is_some_and(|(t, _)| t <= now) {
            self.g1_finish();
        }
        self.g1_dma();
        for ch in 0..4 {
            if self.g2_end[ch].is_some_and(|t| t <= now) {
                self.g2_finish(ch as u32);
            }
        }
        if self.pd.copy.is_some_and(|c| c.ends() <= now) {
            self.pd_finish();
        }
        for (b, at) in self.render_done.iter_mut().enumerate() {
            if at.is_some_and(|t| t <= now) {
                *at = None;
                self.intc.raise_normal(b as u32);
            }
        }
        self.intc.set_external(holly::ext::GDROM, self.gdrom.irq());
        if let Some(b) = &mut self.bba {
            b.advance(now);
            self.intc.set_external(holly::ext::EXPANSION, b.irq());
        }
        // The AICA's thread may run this far. Told here, when the other devices run (an
        // extra deadline would change nothing: `extra_deadline`, tests/quiet_boundaries.rs).
        self.aica_flush(now);
        self.aica.time(now);
        self.aica_line(now, self.intc.ext_enabled(holly::ext::AICA));
        self.reschedule();
    }

    /// The AICA's interrupt line into `ISTEXT`: its changes up to [`crate::aica::LINE_DELAY`]
    /// cycles ago applied. With `wait`, the AICA's thread first brought to `now`, so that
    /// all of them are known (the CPU reads `ISTEXT` or could take the interrupt); without,
    /// only those the thread has already logged, which nothing can see until a `wait`.
    fn aica_line(&mut self, now: u64, wait: bool) {
        if wait {
            self.aica_flush(now);
            self.aica.sync(now);
        }
        for (_, up) in self.aica.take_line_changes(now.saturating_sub(crate::aica::LINE_DELAY)) {
            self.intc.set_external(holly::ext::AICA, up);
        }
    }

    /// When the AICA's line could next change `ISTEXT`, while the interrupt is enabled.
    fn aica_line_deadline(&self) -> u64 {
        if !self.intc.ext_enabled(holly::ext::AICA) {
            return u64::MAX;
        }
        let next = self.aica.next_line_change().unwrap_or(u64::MAX);
        let unknown = self.aica.line_bound().max(self.aica.reached());
        next.min(unknown).saturating_add(crate::aica::LINE_DELAY)
    }

    /// A CPU access to Holly's interrupt registers: reading a status register or changing
    /// a mask needs the AICA's line as it is now.
    fn intc_access(&mut self, off: u32, write: bool) {
        let off = off & !3;
        if (!write && (off == holly::ISTNRM || off == holly::ISTEXT)) || (write && holly::Intc::is_mask(off)) {
            self.aica_line(self.now, true);
        }
    }

    /// Send each field from now on to `display` (the SPG then marks where fields end).
    /// Take from `run` what its host made for it: the display, the boot ROM image, the
    /// disc, the network cable, the Maple devices and input script, the sound chip's
    /// thread (with this console's chip state in it, from `aica`, [`crate::aica::Aica::save_state`]).
    /// `self` is a console read from a save state, `run` the one the run's flags built.
    pub fn adopt_host(&mut self, run: &mut Dreamcast, aica: &[u8], devices: &[(usize, usize, Vec<u8>)]) -> Result<(), crate::state::Error> {
        let err = |m: String| crate::state::Error(m);
        // What can be found wrong without changing anything is checked first, so a state
        // that does not fit leaves `run` as it was (the window loads into a running console).
        match (&self.bba, &run.bba) {
            (Some(_), Some(_)) | (None, None) => {}
            (s, _) => return Err(err(format!("the state has {} Broadband Adapter; give the run {}", if s.is_some() { "a" } else { "no" }, if s.is_some() { "--net" } else { "--no-bba" }))),
        }
        for (port, slot, _) in devices {
            let there = if *slot == 0 { run.maple.ports.get(*port).is_some_and(|d| d.is_some()) } else { run.maple.slots.get(*port).and_then(|s| s.get(*slot - 1)).is_some_and(|d| d.is_some()) };
            if !there {
                return Err(err(format!("the state has a device in port {}{} that this run does not (--pads, --vmu)", (b'A' + *port as u8) as char, slot)));
            }
        }
        let plugged = run.maple.ports.iter().flatten().count() + run.maple.slots.iter().flatten().flatten().count();
        if devices.len() != plugged {
            return Err(err(format!("this run has {plugged} Maple devices, the state {} (--pads, --vmu)", devices.len())));
        }
        self.rom = std::mem::take(&mut run.rom);
        self.gdrom.disc = run.gdrom.disc.take();
        self.gdrom.profile = run.gdrom.profile;
        self.extra_deadline = run.extra_deadline;
        match (&mut self.bba, &mut run.bba) {
            (Some(b), Some(r)) => b.wire = r.wire.take(),
            (None, None) => {}
            (s, _) => return Err(err(format!("the state has {} Broadband Adapter; give the run {}", if s.is_some() { "a" } else { "no" }, if s.is_some() { "--net" } else { "--no-bba" }))),
        }
        std::mem::swap(&mut self.aica, &mut run.aica);
        self.aica.load_state(aica)?;
        // The devices plugged in are the run's; each takes back the state it had.
        self.maple.ports = std::mem::take(&mut run.maple.ports);
        self.maple.slots = std::mem::take(&mut run.maple.slots);
        self.maple.script = run.maple.script.take();
        self.maple.record = run.maple.record.take();
        if let Some(s) = &mut self.maple.script {
            s.skip_to(self.now);
        }
        let mut found = 0;
        for (port, slot, state) in devices {
            let dev = if *slot == 0 { self.maple.ports[*port].as_mut() } else { self.maple.slots[*port][*slot - 1].as_mut() };
            let Some(dev) = dev else {
                return Err(err(format!("the state has a device in port {}{} that this run does not (--pads, --vmu)", (b'A' + *port as u8) as char, slot)));
            };
            dev.load(state)?;
            found += 1;
        }
        let plugged = self.maple.ports.iter().flatten().count() + self.maple.slots.iter().flatten().flatten().count();
        if found != plugged {
            return Err(err(format!("this run has {plugged} Maple devices, the state {found} (--pads, --vmu)")));
        }
        self.display = run.display.take();
        self.spg.watch_fields(self.display.is_some(), self.now);
        self.reschedule();
        Ok(())
    }

    /// Each Maple device's state, for [`Dreamcast::adopt_host`]: (port, 0 for the port's
    /// own device or 1-5 for a slot, state).
    pub fn device_states(&self) -> Vec<(usize, usize, Vec<u8>)> {
        let mut v = Vec::new();
        for p in 0..4 {
            if let Some(d) = &self.maple.ports[p] {
                v.push((p, 0, d.save()));
            }
            for (s, d) in self.maple.slots[p].iter().enumerate() {
                if let Some(d) = d {
                    v.push((p, s + 1, d.save()));
                }
            }
        }
        v
    }

    /// Whether a write is on its way to VRAM from the renderer (a save state waits for it).
    pub fn settle_vram(&mut self) {
        self.vram.settle();
    }

    pub fn show(&mut self, display: Box<dyn crate::display::Display>, area: crate::display::Area) {
        self.display = Some((display, area));
        self.spg.watch_fields(true, self.now);
        self.reschedule();
    }

    /// The picture shown in the field that just ended, read as the display does.
    fn field_ended(&mut self, now: u64) {
        let Some((mut d, area)) = self.display.take() else { return };
        let second = self.spg.last_field_second;
        let mut frame = std::mem::take(&mut self.frame);
        {
            // The registers apart from the VRAM, which the scan may have to settle.
            let holly = &self.holly;
            let reg = |o: u32| {
                let o = (pvr::PVR_REG_BASE + o - HOLLY_BASE) as usize;
                u32::from_le_bytes(holly[o..o + 4].try_into().unwrap())
            };
            crate::display::scan(&reg, &mut self.vram, second, area, &mut frame);
            d.field(&frame, now, crate::display::field_rate(&reg));
        }
        self.frame = frame;
        self.display = Some((d, area));
    }

    /// A started G1 DMA begins once the drive has data and moves it as the drive has it
    /// (`gdrom::Gdrom::dma_plan`: the GDemu's bus rate, `hil/tests/gd_time` dma, whatever the
    /// profile); at its end the data is in RAM, `SB_GDST` clears and G1_DMA_END is raised.
    /// `SB_GDLEND` and `SB_GDSTARD` count as it goes.
    fn g1_dma(&mut self) {
        if self.g1_end.is_some() || self.holly32(SB_GDST) & 1 == 0 || self.holly32(SB_GDEN) & 1 == 0 || !self.gdrom.dma_ready() {
            return;
        }
        let n = self.holly32(SB_GDLEN).min(self.gdrom.dma_left() as u32);
        self.g1_plan = self.gdrom.dma_plan(self.now, n as usize);
        self.g1_end = Some((self.g1_plan.end().max(self.now + 1), n));
        self.reschedule();
    }

    fn g1_finish(&mut self) {
        let Some((end, n)) = self.g1_end.take() else { return };
        self.g1_plan = Default::default();
        let dest = self.holly32(SB_GDSTAR) & 0x1FFF_FFE0;
        let data = self.gdrom.dma_take(n as usize, end);
        for (i, b) in data.iter().enumerate() {
            if let Loc::Ram(o) = self.locate(dest + i as u32) {
                self.ram[o] = *b;
            }
        }
        self.set_holly32(SB_GDSTARD, dest + data.len() as u32);
        self.set_holly32(SB_GDLEND, data.len() as u32);
        self.set_holly32(SB_GDST, 0);
        self.intc.raise_normal(holly::nrm::G1_DMA_END);
        self.intc.set_external(holly::ext::GDROM, self.gdrom.irq());
    }

    fn g2_reg(&self, ch: u32, off: u32) -> u32 {
        self.holly32(SB_G2_BASE + ch * 0x20 + off)
    }

    /// A G2 DMA start (`hil/tests/g2_dma`, channel 0): status reads 1 until the transfer
    /// ends, after 861 CPU cycles per 32-byte block from system RAM to the G2 bus and 1412
    /// per block back (7.4 and 4.5 MB/s; sizes 32 B to 64 KB fit within the probe's polling
    /// step). Channel 0's hardware trigger (trigger select 1, as KOS and games start the
    /// AICA's) starts on the same write, and goes to the AICA at 1237 per block, with
    /// its CPU held in reset. The address and length registers do not count. Not modelled:
    /// the interrupt trigger and the other channels' hardware trigger (refused, and
    /// logged), suspend, a transfer stopped by clearing the enable, the bus's other
    /// masters, and where the data is during the transfer (it moves at the end).
    fn g2_start(&mut self, ch: u32) {
        if self.g2_end[ch as usize].is_some() || self.g2_reg(ch, g2::EN) & 1 == 0 {
            return;
        }
        let regs: [u32; 8] = std::array::from_fn(|i| self.g2_reg(ch, 4 * i as u32));
        let trigger = self.g2_reg(ch, g2::TSEL) & 3;
        if trigger > 1 || trigger == 1 && ch != 0 {
            if self.g2_refused.len() < 64 {
                self.g2_refused.push((self.now, ch, regs));
            }
            return;
        }
        if self.g2_log.len() < 4096 {
            self.g2_log.push((self.now, ch, regs));
        }
        let blocks = (self.g2_reg(ch, g2::LEN) & 0x7FFF_FFE0) as u64 / 32;
        let per = match (self.g2_reg(ch, g2::DIR) & 1, trigger) {
            (0, 0) => 861,
            (0, _) => 1237,
            _ => 1412,
        };
        // The Broadband Adapter's packet buffer (`hil/tests/bba_time`, channel 1, 32 bytes to
        // 16 KB): 419 cycles a block there and 296 back, and 139 and 264 for each transfer.
        let g2a = self.g2_reg(ch, g2::STAG) & 0x1FFF_FFE0;
        let (first, per) = match self.g2_reg(ch, g2::DIR) & 1 {
            _ if self.bba.is_none() || !crate::bba::BUFFER.contains(&g2a) => (0, per),
            0 => (139, 419),
            _ => (264, 296),
        };
        let end = self.now + first + blocks * per;
        self.g2_end[ch as usize] = Some(end);
        if first != 0
            && let Some(b) = &mut self.bba
        {
            b.advance(self.now);
            b.dma(end, first == 264);
        }
        self.reschedule();
    }

    /// The end of a G2 DMA: the data moves (the G2 memory modelled is AICA RAM and the
    /// Broadband Adapter's packet buffer), the
    /// status clears, the enable too if the length's bit 31 asked, and the channel's end
    /// interrupt is raised (all as measured).
    fn g2_finish(&mut self, ch: u32) {
        self.g2_end[ch as usize] = None;
        let len = self.g2_reg(ch, g2::LEN);
        let (g2a, sys) = (self.g2_reg(ch, g2::STAG) & 0x1FFF_FFE0, self.g2_reg(ch, g2::STAR) & 0x1FFF_FFE0);
        let to_g2 = self.g2_reg(ch, g2::DIR) & 1 == 0;
        let n = len & 0x7FFF_FFE0;
        // KOS sends and receives long frames so.
        if self.bba.is_some() && crate::bba::BUFFER.contains(&g2a) {
            for i in (0..n).step_by(4) {
                let a = g2a.wrapping_add(i);
                let Loc::Ram(r) = self.locate(sys.wrapping_add(i)) else { continue };
                if !crate::bba::BUFFER.contains(&a) {
                    break;
                }
                if to_g2 {
                    let v = u32::from_le_bytes(self.ram[r..r + 4].try_into().unwrap());
                    self.bba_write(a - crate::bba::BASE, 4, v, self.now);
                } else {
                    let v = self.bba.as_mut().unwrap().read(a - crate::bba::BASE, 4, self.now);
                    self.ram[r..r + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            return self.g2_done(ch, len);
        }
        // Of the rest only sound RAM is modelled on the G2 side; the bytes outside it, or
        // with no system RAM behind them, are skipped.
        let in_aica = |i: u32| (0x0080_0000..0x0100_0000).contains(&g2a.wrapping_add(i));
        let aica_off = |i: u32| ((g2a.wrapping_add(i) - 0x0080_0000) as usize & (AICA_RAM_SIZE - 1)) as u32;
        if to_g2 {
            let mut i = 0;
            while i < n {
                // A run of bytes going to sound RAM from system RAM.
                let start = i;
                let mut run = Vec::new();
                while i < n && in_aica(i) && matches!(self.locate(sys.wrapping_add(i)), Loc::Ram(_)) {
                    let Loc::Ram(r) = self.locate(sys.wrapping_add(i)) else { unreachable!() };
                    run.push(self.ram[r]);
                    i += 1;
                }
                if run.is_empty() {
                    i += 1;
                } else {
                    self.aica_flush(self.now);
                    self.aica.write_block(self.now, aica_off(start), &run);
                }
            }
        } else if n > 0 && in_aica(0) {
            self.aica_flush(self.now);
            let data = self.aica.read_block(self.now, aica_off(0), n);
            for i in 0..n {
                if !in_aica(i) {
                    break;
                }
                if let Loc::Ram(r) = self.locate(sys.wrapping_add(i)) {
                    self.ram[r] = data[i as usize];
                }
            }
        }
        self.g2_done(ch, len);
    }

    /// The registers and the interrupt at the end of a G2 DMA of `len` (the register).
    fn g2_done(&mut self, ch: u32, len: u32) {
        let base = SB_G2_BASE + ch * 0x20;
        self.set_holly32(base + g2::ST, 0);
        if len & 0x8000_0000 != 0 {
            self.set_holly32(base + g2::EN, 0);
        }
        self.intc.raise_normal(holly::nrm::G2_AICA_DMA_END + ch);
    }

    /// A write to a PVR-DMA register ([`crate::pvr_dma`]): the range, an address checked as
    /// it is set, a start, an abort.
    fn pd_written(&mut self, p: u32, v: u32) {
        use crate::pvr_dma::{self as pd, PvrDma};
        match p {
            pd::APRO => self.pd.write_apro(v),
            pd::STAP if !PvrDma::pvr_ok(v) => self.intc.raise_error(holly::err::PVR_DMA_ILLEGAL_ADDRESS),
            pd::STAR if !self.pd.ram_ok(v) => self.intc.raise_error(holly::err::PVR_DMA_ILLEGAL_ADDRESS),
            pd::EN if v & 1 == 0 => {
                self.pd.abort(self.now);
                self.reschedule();
            }
            pd::ST => {
                // With SB_PDEN 0 a start does nothing, and so does the hardware trigger's
                // (SB_PDTSEL 1, not modelled).
                if v & 1 != 0 && self.pd.copy.is_none() && self.holly32(pd::EN) & 1 != 0 && self.holly32(pd::TSEL) & 1 == 0 {
                    let r = |a| self.holly32(a);
                    let (stap, star, len, dir) = (r(pd::STAP), r(pd::STAR), r(pd::LEN), r(pd::DIR));
                    if self.pd.start(self.now, stap, star, len, dir).is_err() {
                        self.intc.raise_error(holly::err::PVR_DMA_ILLEGAL_ADDRESS);
                    }
                    self.reschedule();
                }
                // The status, for 8- and 16-bit reads too.
                self.set_holly32(pd::ST, self.pd.copy.is_some() as u32);
            }
            _ => {}
        }
    }

    /// The end of a PVR-DMA copy (done, stopped, or at the RAM range's end): the blocks it
    /// moved land, the counters show them, and the end bit or the overrun bit is raised.
    fn pd_finish(&mut self) {
        use crate::pvr_dma::{self as pd, End, PvrDma};
        let Some(c) = self.pd.copy.take() else { return };
        let pvr = PvrDma::pvr_phys(c.pvr);
        for i in 0..c.blocks * 8 {
            let (ram, side) = (c.ram + 4 * i, pvr + 4 * i);
            if c.to_ram {
                let v = self.pd_side_read(side);
                if let Loc::Ram(o) = self.locate(ram) {
                    self.ram[o..o + 4].copy_from_slice(&v.to_le_bytes());
                }
            } else {
                let v = match self.locate(ram) {
                    Loc::Ram(o) => u32::from_le_bytes(self.ram[o..o + 4].try_into().unwrap()),
                    _ => 0,
                };
                self.pd_side_write(side, v);
            }
        }
        let [stapd, stard, lend] = PvrDma::counters(&c, c.blocks);
        self.set_holly32(pd::STAPD, stapd);
        self.set_holly32(pd::STARD, stard);
        self.set_holly32(pd::LEND, lend);
        self.set_holly32(pd::ST, 0);
        match c.end {
            End::Done => self.intc.raise_normal(holly::nrm::PVR_DMA_END),
            End::Overrun => self.intc.raise_error(holly::err::PVR_DMA_OVERRUN),
            End::Aborted => {}
        }
    }

    /// A word of the PVR side as a copy reads it: texture memory, or a PVR register as the
    /// CPU would read it.
    fn pd_side_read(&mut self, a: u32) -> u32 {
        match self.locate(a) {
            Loc::Vram(o) => u32::from_le_bytes(self.vram.peek(o, 4).try_into().unwrap()),
            Loc::Holly(o) => self.holly_read(a).unwrap_or_else(|| u32::from_le_bytes(self.holly[o..o + 4].try_into().unwrap())),
            _ => 0,
        }
    }

    /// A word to the PVR side as a copy writes it: as the CPU's 32-bit write would (a PVR
    /// register's write reaches the devices that react to one).
    fn pd_side_write(&mut self, a: u32, v: u32) {
        match self.locate(a) {
            Loc::Vram(o) => self.vram.at(o, 4).copy_from_slice(&v.to_le_bytes()),
            Loc::Holly(o) => {
                self.holly[o..o + 4].copy_from_slice(&v.to_le_bytes());
                self.holly_written(a, v);
            }
            _ => {}
        }
    }

    /// A CPU access while a PVR-DMA copy runs: one to the PVR side makes the copy later, and
    /// a read takes longer itself ([`crate::pvr_dma::slow`]).
    #[cold]
    fn pd_access(&mut self, a: u32, write: bool) {
        use crate::pvr_dma::{self as pd, slow};
        let p = a & 0x1FFF_FFFF;
        let cost = match (self.locate(p), write) {
            (Loc::Vram(_), false) => slow::VRAM_READ,
            (Loc::Vram(_), true) => slow::VRAM_WRITE,
            (Loc::Holly(_), false) if pd::PVR_REGS.contains(&p) => slow::PVR_REG_READ,
            (Loc::Holly(_), false) if pd::BLOCK.contains(&p) => slow::PD_READ,
            _ => return,
        };
        let at = self.bus_s.unwrap_or(self.now);
        let held = self.pd.slow(at, cost);
        if !write {
            self.read_hold += held;
        }
        self.reschedule();
    }

    /// Holly registers a write does not change: a G2 DMA channel's length while it is
    /// enabled (`hil/tests/g2_dma`: a new length written then was not used).
    fn holly_locked(&self, p: u32) -> bool {
        (SB_G2_BASE..SB_G2_BASE + 0x80).contains(&p) && (p - SB_G2_BASE) % 0x20 == g2::LEN && self.g2_reg((p - SB_G2_BASE) / 0x20, g2::EN) & 1 != 0
            // SB_MSYS and SB_MDTSEL while Maple DMA is enabled (the manual, and
            // hil/tests/maple_time: SB_MSYS reads back unchanged).
            || (p == maple::BASE + maple::MSYS || p == maple::BASE + maple::MDTSEL) && self.holly32(maple::BASE + maple::MDEN) & 1 != 0
    }

    /// The cycle the CPU has reached.
    pub fn now(&self) -> u64 {
        self.now
    }

    /// A render started: raise its done bits (`ISTNRM` 0-2: video, ISP, TSP) at these
    /// cycles (a render started before and not done is replaced).
    /// When the render in progress raises its TSP-done bit, if one is still due.
    pub fn render_tsp_due(&self) -> Option<u64> {
        self.render_done[2]
    }

    pub fn schedule_render_done(&mut self, at: [u64; 3]) {
        self.render_done = at.map(Some);
        self.reschedule();
    }

    fn reschedule(&mut self) {
        self.deadline = self
            .spg
            .next_event()
            .min(self.maple.next_event().unwrap_or(u64::MAX))
            .min(self.gdrom.next_event().unwrap_or(u64::MAX))
            .min(self.g1_end.map_or(u64::MAX, |e| e.0))
            .min(self.g2_end.iter().flatten().copied().min().unwrap_or(u64::MAX))
            .min(self.render_done.iter().flatten().copied().min().unwrap_or(u64::MAX))
            .min(self.pd.copy.map_or(u64::MAX, |c| c.ends()))
            .min(self.bba.as_ref().and_then(|b| b.next_event()).unwrap_or(u64::MAX))
            .min(self.aica_line_deadline())
            .min((self.now / AICA_HINT + 1) * AICA_HINT);
        if let Some(k) = self.extra_deadline {
            self.deadline = self.deadline.min((self.now / k + 1) * k);
        }
    }

    fn bba_read(&mut self, off: u32, n: u32) -> u32 {
        // A read can see the chip move (a frame arrived, a transmission ended): counted as
        // a write so the quiet loop looks again.
        self.io_writes += 1;
        let now = self.now;
        let b = self.bba.as_mut().unwrap();
        b.advance(now);
        let wait = b.read_wait(off, now);
        b.used(off, n as usize, false, now);
        let v = b.read(off, n, now);
        self.read_hold = wait;
        v
    }

    /// The CPU uses the adapter's memory: the chip waits for it.
    fn bba_used(&mut self, off: u32, n: usize, write: bool) {
        let now = self.now;
        let b = self.bba.as_mut().unwrap();
        b.advance(now);
        b.used(off, n, write, now);
        self.reschedule();
    }

    /// A write of the CPU's: into its queue to the adapter.
    fn bba_posted_write(&mut self, off: u32, n: u32, v: u32) {
        let s = self.bus_cycle();
        let at = self.bba_posted.write(off, n as usize, s);
        self.bba_used(off, n as usize, true);
        self.bba_write(off, n, v, at);
    }

    /// A write that reaches the adapter at cycle `at`.
    fn bba_write(&mut self, off: u32, n: u32, v: u32, at: u64) {
        self.io_writes += 1;
        let now = self.now;
        let b = self.bba.as_mut().unwrap();
        b.advance(now);
        b.reaches(at);
        b.write(off, n, v, now);
        let irq = b.irq();
        self.intc.set_external(holly::ext::EXPANSION, irq);
        self.reschedule();
    }

    fn gdrom_read(&mut self, off: u32) -> u16 {
        // A read can change the drive (the status read drops its interrupt, the last data
        // read completes the command): counted as a write so the quiet loop looks again.
        self.io_writes += 1;
        // A read can schedule the drive's next step (the last word of a piece taken: the next
        // piece, or completion), at the drive's present time.
        let before = self.gdrom.next_event();
        self.gdrom.advance(self.now);
        let v = self.gdrom.read(off);
        self.intc.set_external(holly::ext::GDROM, self.gdrom.irq());
        if self.gdrom.next_event() != before {
            self.reschedule();
        }
        v
    }

    fn gdrom_write(&mut self, off: u32, v: u16) {
        self.io_writes += 1;
        self.gdrom.write(off, v, self.now);
        self.intc.set_external(holly::ext::GDROM, self.gdrom.irq());
        self.reschedule();
    }

    /// Send the AICA's thread the writes it has taken by cycle `t`.
    fn aica_flush(&mut self, t: u64) {
        while self.aica_q.front().is_some_and(|w| w.at() <= t) {
            match self.aica_q.pop_front().unwrap() {
                AicaWrite::Word { at, space, off, size, v } => self.aica.write(at, space, off, size, v),
                AicaWrite::Line { at, off, data } => self.aica.write_block(at, off, &data),
            }
        }
    }

    /// The cycle the access in progress started on the bus (or now, for one that did not
    /// come through [`PhysMem::bus_start`]).
    fn bus_cycle(&mut self) -> u64 {
        self.bus_s.take().map_or(self.now, |s| s.max(self.now))
    }

    /// A read from the AICA: it sees what the AICA has taken when it gets there, which is
    /// ahead of the writes still in the AICA's buffer. While the AICA's own DMA runs it is
    /// served late ([`crate::aica::Chip::read_wait`]), or cut off by G2's TR timeout.
    fn aica_read(&mut self, space: crate::aica::Space, off: usize, size: u8) -> u32 {
        use crate::aica::{ReadResult, bus};
        let s = self.bus_cycle();
        let s = self.g2w.read_ready(s);
        self.aica_flush(s);
        let w = match self.aica.read_or_wait(s, space, off as u32, size) {
            ReadResult::Now(v) => return v,
            ReadResult::Wait(w) => w,
            ReadResult::Never => {
                self.locked_up = Some("an SH-4 read of sound RAM with every window booked (hil/tests/g2_starve)");
                // Counted as I/O, so that a quiet run ends here and the machine sees it.
                self.io_writes += 1;
                return 0;
            }
        };
        let (first, last) = (w.first.max(s), w.last.max(w.first).max(s));
        // Each 16-bit half on the bus has the timeout to itself.
        let limit = (self.holly32(SB_G2TRTO) & 0xFFF) as u64 * bus::G2_CLOCK;
        let cut = if first - s > limit {
            Some(s + limit)
        } else if last - first > limit {
            Some(first + limit)
        } else {
            None
        };
        if let Some(at) = cut {
            self.intc.raise_error(holly::err::G2_CPU_TIMEOUT);
            self.read_hold = (at + bus::TIMEOUT_TO_DATA).saturating_sub(s + bus::AICA_READ);
            // What the console returns then is what was last on the 16-bit bus (another
            // device's traffic too): not modelled.
            return 0;
        }
        self.aica_flush(last);
        let data = match w.at_end {
            0 => last + bus::SLOT_TO_DATA,
            n => last + bus::END_TO_DATA + (n as u64 - 1) * bus::HALF,
        };
        self.read_hold = data.saturating_sub(s + bus::AICA_READ);
        self.aica.read(last, space, off as u32, size)
    }

    fn aica_write(&mut self, space: crate::aica::Space, off: usize, size: u8, v: u32) {
        self.io_writes += 1;
        let s = self.bus_cycle();
        let s = self.g2w.write_ready(s);
        let at = self.g2w.write(s);
        self.aica_q.push_back(AicaWrite::Word { at, space, off: off as u32, size, v });
    }

    fn maple_start(&mut self) {
        if self.holly32(maple::BASE + maple::MDEN) & 1 == 0 {
            return;
        }
        let (table, msys) = (self.holly32(maple::BASE + maple::MDSTAR), self.holly32(maple::BASE + maple::MSYS));
        self.maple.start(&mut RamPort(&mut self.ram), table, msys, self.now);
        self.reschedule();
    }

    /// After a 32-bit write to a Holly register: the devices that react to one.
    fn holly_written(&mut self, p: u32, v: u32) {
        let spg = |off| p == pvr::PVR_REG_BASE + off;
        if spg(pvr::SPG_HBLANK_INT) || spg(pvr::SPG_VBLANK_INT) || spg(pvr::SPG_CONTROL) || spg(pvr::SPG_LOAD)
            || spg(pvr::SPG_VBLANK) || spg(pvr::FB_R_CTRL) || spg(pvr::SPG_HBLANK) || spg(pvr::SPG_WIDTH)
        {
            let regs = self.spg_regs();
            self.spg.configure(regs, self.now);
            self.reschedule();
        } else if p == MDST && v & 1 != 0 {
            self.maple_start();
        } else if p == maple::BASE + maple::MDEN && v & 1 == 0 && self.maple.busy() {
            self.maple.disable();
            self.reschedule();
        } else if p == SB_GDST && v & 1 != 0 {
            self.g1_dma();
            if self.g1_log.len() < 4096 {
                let n = self.g1_end.map_or(u32::MAX, |e| e.1);
                self.g1_log.push((self.now, self.holly32(SB_GDSTAR), self.holly32(SB_GDLEN), n));
            }
        } else if p == SB_GDEN && v & 1 == 0 {
            // Disabling stops a transfer in progress.
            self.g1_end = None;
            self.g1_plan = Default::default();
            self.set_holly32(SB_GDST, 0);
        } else if (SB_G2_BASE..SB_G2_BASE + 0x80).contains(&p) && (p - SB_G2_BASE) % 0x20 == g2::ST && v & 1 != 0 {
            self.g2_start((p - SB_G2_BASE) / 0x20);
        } else if crate::pvr_dma::BLOCK.contains(&p) {
            self.pd_written(p, v);
        } else if p == SB_C2DST && v & 1 != 0 {
            let (dest, len) = (self.holly32(SB_C2DSTAT), self.holly32(SB_C2DLEN));
            self.ch2_req = Some(crate::sh4::dmac::Ch2Request { dest, len });
        }
    }

    /// Holly registers whose value comes from a device rather than storage.
    fn holly_read(&self, p: u32) -> Option<u32> {
        match p {
            SPG_STATUS => Some(self.spg.status(self.now)),
            MDST => Some(self.maple.busy() as u32),
            SB_SBREV => Some(SBREV),
            // PVR-DMA's status and counters as they are when the read reaches them.
            crate::pvr_dma::ST => Some(self.pd.busy(self.bus_s.unwrap_or(self.now)) as u32),
            crate::pvr_dma::STAPD | crate::pvr_dma::STARD | crate::pvr_dma::LEND if self.pd.copy.is_some() => {
                let c = self.pd.copy.unwrap();
                let k = c.moved(self.bus_s.unwrap_or(self.now));
                Some(crate::pvr_dma::PvrDma::counters(&c, k)[((p - crate::pvr_dma::STAPD) / 4) as usize])
            }
            // Write-only (hil/tests/pvr_dma `R`).
            crate::pvr_dma::APRO => Some(0),
            SB_FFST => Some(self.g2w.status(self.now)),
            // While a G1 DMA runs, what it has moved (`gd_time` dma: 32-byte steps).
            SB_GDLEND if self.g1_end.is_some() => Some(self.g1_plan.moved(self.now) as u32),
            SB_GDSTARD if self.g1_end.is_some() => Some((self.holly32(SB_GDSTAR) & 0x1FFF_FFE0) + self.g1_plan.moved(self.now) as u32),
            // G1's timing registers (SB_G1RRC-SB_G1CRDYC), SB_G1SYSM and SB_GDAPRO read 0
            // whatever was written (hil/tests/gd_time, 32-bit reads on the HIL console).
            0x005F_7480..=0x005F_74BB => Some(0),
            _ => None,
        }
    }

    /// Copy a flash image in (at most 128 KB). Writes go through its command protocol
    /// ([`crate::flash`]).
    pub fn load_flash(&mut self, image: &[u8]) {
        let n = image.len().min(FLASH_SIZE);
        self.flash[..n].copy_from_slice(&image[..n]);
    }

    /// Copy a boot ROM image in (at most 2 MB).
    pub fn load_rom(&mut self, image: &[u8]) {
        let n = image.len().min(BOOT_ROM_SIZE);
        self.rom[..n].copy_from_slice(&image[..n]);
    }

    #[inline]
    fn locate(&self, a: u32) -> Loc {
        let a = a & 0x1FFF_FFFF;
        // By the top byte first: RAM, VRAM and the TA are what programs use most.
        match a >> 24 {
            0x0C..=0x0F => Loc::Ram((a as usize) & (RAM_SIZE - 1)),
            0x10 | 0x12 if a & 0x0080_0000 == 0 => Loc::TaPoly,
            0x10 | 0x12 => Loc::TaYuv,
            0x04 => Loc::Vram((a & VRAM_MASK) as usize),
            0x05 => Loc::Vram(map32(a & VRAM_MASK) as usize),
            // The 64-bit path, or the 32-bit one when the area's LMMODE bit is set.
            0x11 | 0x13 => {
                let lm = self.holly32(if a >> 24 == 0x11 { SB_LMMODE0 } else { SB_LMMODE1 }) & 1 != 0;
                Loc::Vram(if lm { map32(a & VRAM_MASK) } else { a & VRAM_MASK } as usize)
            }
            0x00 => match a {
                0x0000_0000..=0x001F_FFFF => Loc::Rom(a as usize),
                0x0020_0000..=0x0021_FFFF => Loc::Flash((a - 0x0020_0000) as usize),
                holly::BASE..=0x005F_6957 => Loc::Intc(a - holly::BASE),
                crate::gdrom::BASE..=crate::gdrom::END => Loc::Gdrom(a - crate::gdrom::BASE),
                HOLLY_BASE..=0x005F_9FFF => Loc::Holly((a - HOLLY_BASE) as usize),
                AICA_REG_BASE..=0x0070_FFFF => Loc::AicaReg(((a - AICA_REG_BASE) & 0x7FFF) as usize),
                crate::rtc::BASE..=crate::rtc::END => Loc::Rtc(a - crate::rtc::BASE),
                0x0080_0000..=0x00FF_FFFF => Loc::AicaRam((a as usize - 0x0080_0000) & (AICA_RAM_SIZE - 1)),
                _ => Loc::None,
            },
            0x01 if self.bba.is_some() => Loc::Bba(a - crate::bba::BASE),
            // The G2 area for the AICA again (hil/tests/aica_regs: registers and RAM).
            0x02 if a >= 0x0270_0000 => self.locate(a - 0x0200_0000),
            _ => Loc::None,
        }
    }

    fn note(&mut self, a: u32, k: Access) {
        // One entry per aligned word and kind, so a 32-bit access logs once.
        let e = (a & 0x1FFF_FFFC, k);
        if self.unmapped.len() < 64 && self.unmapped.last() != Some(&e) {
            self.unmapped.push(e);
        }
    }

    fn get(&mut self, a: u32) -> u8 {
        match self.locate(a) {
            Loc::Rom(o) => self.rom[o],
            Loc::Flash(o) => self.flash[o],
            Loc::Holly(o) => self.holly[o],
            Loc::Gdrom(o) => {
                if o & 3 != 0 {
                    0
                } else {
                    self.gdrom_read(o) as u8
                }
            }
            Loc::Intc(o) => {
                self.intc_access(o, false);
                (self.intc.read(o & !3) >> (8 * (o & 3))) as u8
            }
            Loc::AicaReg(o) => self.aica_read(crate::aica::Space::Reg, o, 1) as u8,
            Loc::Bba(o) => self.bba_read(o, 1) as u8,
            Loc::Rtc(o) => (self.rtc.read(o, self.now) >> (8 * (o & 3))) as u8,
            Loc::AicaRam(o) => self.aica_read(crate::aica::Space::Ram, o, 1) as u8,
            Loc::Ram(o) => self.ram[o],
            Loc::Vram(o) => self.vram.peek(o, 1)[0],
            Loc::TaPoly | Loc::TaYuv => 0,
            Loc::None => {
                self.note(a, Access::Read);
                0
            }
        }
    }

    fn put(&mut self, a: u32, v: u8) {
        let loc = self.locate(a);
        if !matches!(loc, Loc::Ram(_) | Loc::Vram(_)) {
            self.io_writes += 1;
        }
        match loc {
            Loc::Rom(_) => {}
            Loc::Flash(o) => self.flash_chip.write(&mut self.flash, o, v),
            // Read-only.
            Loc::Holly(o) if (SB_SBREV - HOLLY_BASE..SB_SBREV - HOLLY_BASE + 4).contains(&(o as u32)) => {}
            Loc::Holly(o) => self.holly[o] = v,
            Loc::Gdrom(o) => {
                if o & 3 == 0 {
                    self.gdrom_write(o, v as u16);
                }
            }
            // Registers are 32-bit access only; sub-word writes are dropped and logged.
            Loc::Intc(_) | Loc::TaPoly | Loc::TaYuv | Loc::Rtc(_) => self.note(a, Access::Write),
            Loc::AicaReg(o) => self.aica_write(crate::aica::Space::Reg, o, 1, v as u32),
            Loc::Bba(o) => self.bba_posted_write(o, 1, v as u32),
            Loc::AicaRam(o) => self.aica_write(crate::aica::Space::Ram, o, 1, v as u32),
            Loc::Ram(o) => self.ram[o] = v,
            Loc::Vram(o) => self.vram.at(o, 1)[0] = v,
            Loc::None => self.note(a, Access::Write),
        }
    }
}

impl PhysMem for Dreamcast {
    fn irl(&self, imask: u32) -> Option<u32> {
        self.intc.pending(imask)
    }
    #[inline(always)]
    fn advance(&mut self, now: u64) {
        self.now = now;
        if now >= self.deadline {
            self.run_devices(now);
        }
    }
    fn next_event(&self) -> Option<u64> {
        (self.deadline != u64::MAX).then_some(self.deadline)
    }
    fn io_writes(&self) -> u64 {
        self.io_writes
    }
    fn locked_up(&self) -> Option<&'static str> {
        self.locked_up
    }
    fn take_dreq(&mut self) -> Option<crate::sh4::dmac::Ch2Request> {
        self.ch2_req.take()
    }
    fn dreq_done(&mut self, req: crate::sh4::dmac::Ch2Request, n: u32) {
        self.set_holly32(SB_C2DSTAT, req.dest.wrapping_add(n));
        self.set_holly32(SB_C2DLEN, req.len - n);
        self.set_holly32(SB_C2DST, 0);
        self.intc.raise_normal(holly::nrm::CH2_DMA_END);
    }
    fn bus_ready(&mut self, p: u32, n: usize, write: bool, at: u64) -> u64 {
        // A write to texture memory waits while a PVR-DMA copy runs (crate::pvr_dma::slow).
        if write && self.pd.copy.is_some() && matches!(self.locate(p), Loc::Vram(_)) {
            return at + self.pd.wait(at, crate::pvr_dma::slow::VRAM_WRITE);
        }
        match self.locate(p) {
            Loc::Bba(_) => return self.bba_posted.ready(n, write, at),
            Loc::AicaReg(_) | Loc::AicaRam(_) => {}
            _ => return at,
        }
        match (write, n) {
            (true, 32) => self.g2w.burst_ready(at),
            (true, _) => self.g2w.write_ready(at),
            (false, _) => self.g2w.read_ready(at),
        }
    }
    fn bus_start(&mut self, s: u64) {
        self.bus_s = Some(s);
    }
    fn read_held(&mut self) -> u64 {
        std::mem::take(&mut self.read_hold)
    }
    fn read8(&mut self, a: u32) -> u8 {
        if self.pd.copy.is_some() {
            self.pd_access(a, false);
        }
        self.get(a)
    }
    fn read16(&mut self, a: u32) -> u16 {
        if self.pd.copy.is_some() {
            self.pd_access(a, false);
        }
        match self.locate(a) {
            Loc::Gdrom(o) => return self.gdrom_read(o),
            Loc::AicaReg(o) if a & 1 == 0 => return self.aica_read(crate::aica::Space::Reg, o, 2) as u16,
            Loc::AicaRam(o) if a & 1 == 0 => return self.aica_read(crate::aica::Space::Ram, o, 2) as u16,
            Loc::Bba(o) if a & 1 == 0 => return self.bba_read(o, 2) as u16,
            _ => {}
        }
        // RAM and VRAM straight from storage: an aligned access stays in one region
        // (and on the 32-bit VRAM path in one word), so one decode serves it.
        if a & 1 == 0 {
            match self.locate(a) {
                Loc::Ram(o) => return u16::from_le_bytes([self.ram[o], self.ram[o + 1]]),
                Loc::Vram(o) => return u16::from_le_bytes(self.vram.peek(o, 2).try_into().unwrap()),
                _ => {}
            }
        }
        u16::from_le_bytes([self.get(a), self.get(a + 1)])
    }
    fn read32(&mut self, a: u32) -> u32 {
        if self.pd.copy.is_some() {
            self.pd_access(a, false);
        }
        match self.locate(a) {
            Loc::Ram(o) if a & 3 == 0 => return u32::from_le_bytes(self.ram[o..o + 4].try_into().unwrap()),
            Loc::Vram(o) if a & 3 == 0 => return u32::from_le_bytes(self.vram.peek(o, 4).try_into().unwrap()),
            Loc::Intc(o) => {
                self.intc_access(o, false);
                return self.intc.read(o);
            }
            Loc::Gdrom(o) => return self.gdrom_read(o) as u32,
            Loc::AicaReg(o) if a & 3 == 0 => return self.aica_read(crate::aica::Space::Reg, o, 4),
            Loc::AicaRam(o) if a & 3 == 0 => return self.aica_read(crate::aica::Space::Ram, o, 4),
            Loc::Bba(o) if a & 3 == 0 => return self.bba_read(o, 4),
            Loc::Holly(_) => {
                if let Some(v) = self.holly_read(a & 0x1FFF_FFFF) {
                    return v;
                }
            }
            _ => {}
        }
        u32::from_le_bytes([
            self.get(a),
            self.get(a + 1),
            self.get(a + 2),
            self.get(a + 3),
        ])
    }
    #[inline]
    fn ram_store(&mut self, p: u32, n: usize, v: u32) -> bool {
        let o = p as usize & (RAM_SIZE - 1);
        self.ram[o..o + n].copy_from_slice(&v.to_le_bytes()[..n]);
        true
    }
    fn ram_base(&self) -> *const u8 {
        self.ram.as_ptr()
    }
    fn prefetch_line(&self, a: u32) {
        if matches!((a & 0x1FFF_FFFF) >> 24, 0x0C..=0x0F) {
            crate::sh4::cache::prefetch(self.ram[(a as usize) & (RAM_SIZE - 1)..].as_ptr());
        }
    }
    fn read_line(&mut self, a: u32) -> [u8; crate::sh4::cache::LINE] {
        // (System RAM first: it is what the caches fill from.)
        match self.locate(a) {
            Loc::Ram(o) if a as usize % crate::sh4::cache::LINE == 0 => {
                return self.ram[o..o + crate::sh4::cache::LINE].try_into().unwrap();
            }
            Loc::Bba(o) => {
                self.io_writes += 1;
                self.bba_used(o, crate::sh4::cache::LINE, false);
                let (now, b) = (self.now, self.bba.as_mut().unwrap());
                let mut d = [0u8; crate::sh4::cache::LINE];
                for (i, w) in d.chunks_exact_mut(4).enumerate() {
                    w.copy_from_slice(&b.read(o + 4 * i as u32, 4, now).to_le_bytes());
                }
                return d;
            }
            Loc::AicaRam(o) => {
                let s = self.g2w.read_ready(self.now);
                self.aica_flush(s);
                let b = self.aica.read_block(s, o as u32, crate::sh4::cache::LINE as u32);
                return b.try_into().unwrap();
            }
            _ => {}
        }
        let mut d = [0u8; crate::sh4::cache::LINE];
        for i in 0..crate::sh4::cache::LINE / 4 {
            d[i * 4..i * 4 + 4].copy_from_slice(&self.read32(a + i as u32 * 4).to_le_bytes());
        }
        d
    }
    fn write_line(&mut self, a: u32, d: &[u8; crate::sh4::cache::LINE]) {
        match self.locate(a) {
            Loc::AicaRam(o) => {
                // A store-queue burst or a write-back: into the G2 FIFO as one.
                self.io_writes += 1;
                let s = self.bus_cycle();
                let at = self.g2w.burst(s);
                self.aica_q.push_back(AicaWrite::Line { at, off: o as u32, data: *d });
                return;
            }
            Loc::Bba(o) if self.bba.is_some() => {
                // Its eight words, across the bus as one.
                let s = self.bus_cycle();
                let at = self.bba_posted.write(o, crate::sh4::cache::LINE, s);
                self.bba_used(o, crate::sh4::cache::LINE, true);
                for (i, w) in d.chunks_exact(4).enumerate() {
                    self.bba_write(o + 4 * i as u32, 4, u32::from_le_bytes(w.try_into().unwrap()), at);
                }
                return;
            }
            // The two usual lines, as their eight words' writes below leave them: a
            // write-back to RAM, a store queue's burst into the TA's polygon FIFO.
            Loc::Ram(o) if a as usize % crate::sh4::cache::LINE == 0 => {
                return self.ram[o..o + crate::sh4::cache::LINE].copy_from_slice(d);
            }
            Loc::TaPoly if a as usize % crate::sh4::cache::LINE == 0 => {
                self.io_writes += (crate::sh4::cache::LINE / 4) as u64;
                self.ta_poly.extend(d.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())));
                return;
            }
            _ => {}
        }
        for i in 0..crate::sh4::cache::LINE / 4 {
            let w = u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
            self.write32(a + i as u32 * 4, w);
        }
    }
    fn write8(&mut self, a: u32, v: u8) {
        if self.pd.copy.is_some() {
            self.pd_access(a, true);
        }
        self.put(a, v)
    }
    fn write16(&mut self, a: u32, v: u16) {
        if self.pd.copy.is_some() {
            self.pd_access(a, true);
        }
        match self.locate(a) {
            Loc::Gdrom(o) => return self.gdrom_write(o, v),
            Loc::AicaReg(o) if a & 1 == 0 => return self.aica_write(crate::aica::Space::Reg, o, 2, v as u32),
            Loc::AicaRam(o) if a & 1 == 0 => return self.aica_write(crate::aica::Space::Ram, o, 2, v as u32),
            Loc::Bba(o) if a & 1 == 0 => return self.bba_posted_write(o, 2, v as u32),
            _ => {}
        }
        if a & 1 == 0 {
            match self.locate(a) {
                Loc::Ram(o) => return self.ram[o..o + 2].copy_from_slice(&v.to_le_bytes()),
                Loc::Vram(o) => return self.vram.at(o, 2).copy_from_slice(&v.to_le_bytes()),
                _ => {}
            }
        }
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.put(a + i as u32, b);
        }
    }
    fn write32(&mut self, a: u32, v: u32) {
        if self.pd.copy.is_some() {
            self.pd_access(a, true);
        }
        match self.locate(a) {
            Loc::Ram(o) if a & 3 == 0 => return self.ram[o..o + 4].copy_from_slice(&v.to_le_bytes()),
            Loc::Vram(o) if a & 3 == 0 => return self.vram.at(o, 4).copy_from_slice(&v.to_le_bytes()),
            Loc::Intc(o) => {
                self.io_writes += 1;
                self.intc_access(o, true);
                self.intc.write(o, v);
                self.reschedule();
                return;
            }
            Loc::Gdrom(o) => return self.gdrom_write(o, v as u16),
            Loc::Bba(o) if a & 3 == 0 => return self.bba_posted_write(o, 4, v),
            Loc::AicaReg(o) if a & 3 == 0 => return self.aica_write(crate::aica::Space::Reg, o, 4, v),
            Loc::AicaRam(o) if a & 3 == 0 => return self.aica_write(crate::aica::Space::Ram, o, 4, v),
            Loc::Rtc(o) => {
                self.io_writes += 1;
                self.rtc.write(o, v, self.now);
                return;
            }
            Loc::TaPoly => {
                self.io_writes += 1;
                self.ta_poly.push(v);
                return;
            }
            Loc::TaYuv => {
                self.io_writes += 1;
                self.ta_yuv.push(v);
                return;
            }
            Loc::Holly(_) => {
                if self.holly_locked(a & 0x1FFF_FFFF) {
                    self.io_writes += 1;
                    return;
                }
                for (i, b) in v.to_le_bytes().into_iter().enumerate() {
                    self.put(a + i as u32, b);
                }
                self.holly_written(a & 0x1FFF_FFFF, v);
                return;
            }
            _ => {}
        }
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.put(a + i as u32, b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sh4::Cpu;
    use crate::sh4::cache::{CacheBus, ccr};

    #[test]
    fn ram_mirrors_four_times_and_vram_views_agree() {
        let mut d = Dreamcast::new();
        d.write32(0x0C00_0100, 0xA5A5_0001);
        for m in [0x0D00_0100, 0x0E00_0100, 0x0F00_0100] {
            assert_eq!(d.read32(m), 0xA5A5_0001);
        }
        // Word 1 of bank 0 through the 32-bit path is physical offset 8.
        d.write32(0x0500_0004, 0x1234_5678);
        assert_eq!(d.read32(0x0400_0008), 0x1234_5678);
        d.write32(0x0540_0000, 0x9999_9999); // bank 1 word 0
        assert_eq!(d.read32(0x0400_0004), 0x9999_9999);
        assert_eq!(
            d.read32(0x1100_0008),
            0x1234_5678,
            "texture alias of the 64-bit path"
        );
        assert_eq!(d.read32(0x1300_0008), 0x1234_5678, "0x13: the 64-bit path while SB_LMMODE1 = 0");
        d.write32(SB_LMMODE1, 1);
        assert_eq!(d.read32(0x1300_0004), 0x1234_5678, "and the 32-bit path with it set");
        assert_eq!(d.read32(0x0480_0008), 0x1234_5678, "8 MB mirror");
    }

    #[test]
    fn pt_alpha_ref_is_ff_at_power_on() {
        let mut d = Dreamcast::new();
        assert_eq!(d.read32(0x005F_811C), 0xFF);
    }

    #[test]
    fn rom_is_read_only_and_unmapped_is_logged() {
        let mut d = Dreamcast::new();
        d.load_rom(&[1, 2, 3, 4]);
        d.write32(0, 0xFFFF_FFFF);
        assert_eq!(d.read32(0), 0x0403_0201);
        assert_eq!(d.read32(0x0300_0000), 0);
        assert_eq!(d.unmapped, vec![(0x0300_0000, Access::Read)]);
    }

    #[test]
    fn cpu_boots_from_rom_through_the_cache() {
        let mut d = Dreamcast::new();
        // mov.l value,r1 ; mov.l r1,@r2 ; (r2 set by earlier insns) -- keep it simple:
        // mov #5,r0 ; shll8 r0 ; add #1,r0   -> r0 = 0x501
        let prog = [0xE005u16, 0x4018, 0x7001];
        let bytes: Vec<u8> = prog.iter().flat_map(|w| w.to_le_bytes()).collect();
        d.load_rom(&bytes);
        let mut b = CacheBus::new(d);
        b.set_ccr(ccr::ICE | ccr::ICI | ccr::OCI | ccr::OCE | ccr::CB);
        let mut cpu = Cpu::new(); // pc = 0xA0000000: P2 view of ROM
        cpu.run(&mut b, 3);
        assert_eq!(cpu.r[0], 0x501);
        // The same code through P1 fills the I-cache.
        let mut cpu = Cpu::new();
        cpu.pc = 0x8000_0000;
        cpu.run(&mut b, 3);
        assert_eq!(cpu.r[0], 0x501);
        assert!(b.stats.ic_fills >= 1);
    }

    #[test]
    fn interrupt_registers_are_live_and_drive_the_cpu() {
        use crate::holly::{IML6NRM, ISTNRM, nrm};
        use crate::sh4::Bus;
        let mut b = CacheBus::new(Dreamcast::new());
        let a = 0xA05F_0000;
        b.write32(a + IML6NRM + 0x6900, 1 << nrm::VBLANK_IN);
        b.mem.intc.raise_normal(nrm::VBLANK_IN);
        assert_eq!(b.read32(a + 0x6900 + ISTNRM), 1 << nrm::VBLANK_IN);
        let mut cpu = Cpu::new();
        cpu.set_sr(crate::sh4::sr::MD); // IMASK 0, interrupts enabled
        cpu.pc = 0x8C00_1000;
        let code = b.mem.intc.pending(cpu.imask()).expect("level 6 pending");
        assert!(cpu.enter_interrupt(code));
        assert_eq!((cpu.intevt, cpu.pc), (0x320, 0x600));
        b.write32(a + 0x6900 + ISTNRM, 1 << nrm::VBLANK_IN); // the handler clears it
        assert_eq!(b.mem.intc.pending(0), None);
        // A halfword write to a register is dropped.
        b.write16(a + 0x6900 + IML6NRM, 0);
        assert_eq!(b.read32(a + 0x6900 + IML6NRM), 1 << nrm::VBLANK_IN);
    }

    #[test]
    fn store_queue_burst_fills_the_ta_fifo() {
        use crate::sh4::{Bus, CacheOp, cache::sq};
        let mut b = CacheBus::new(Dreamcast::new());
        // External address 0x1000_0000 = QACR 4 (0b100 << 2 = 0x10) in bits 4:2.
        b.write32(sq::QACR0, 0x10);
        for i in 0..8 {
            b.write32(sq::BASE + 4 * i, 0x1000 + i);
        }
        b.cache_op(CacheOp::Pref, sq::BASE); // offset 0 -> 0x1000_0000
        b.cache_op(CacheOp::Pref, sq::BASE); // second burst
        assert_eq!(b.mem.ta_poly.len(), 16);
        assert_eq!(
            &b.mem.ta_poly[..8],
            &(0..8).map(|i| 0x1000 + i).collect::<Vec<u32>>()[..]
        );
        // The YUV path (bit 23) and the 0x1200_0000 mirror.
        b.mem.write32(0x1080_0000, 7);
        b.mem.write32(0x1280_0000, 8);
        b.mem.write32(0x1200_0020, 9);
        assert_eq!(b.mem.ta_yuv, vec![7, 8]);
        assert_eq!(b.mem.ta_poly.len(), 17);
        assert!(b.mem.unmapped.is_empty());
        // Byte writes to the FIFO are not valid accesses.
        b.mem.write8(0x1000_0000, 1);
        assert_eq!(b.mem.ta_poly.len(), 17);
        assert!(!b.mem.unmapped.is_empty());
    }

    #[test]
    fn registers_hold_what_is_written() {
        let mut d = Dreamcast::new();
        d.write32(0x005F_8008, 7);
        assert_eq!(d.read32(0x005F_8008), 7);
        d.write32(0x0070_0400, 3);
        assert_eq!(d.read32(0x0070_0400), 3);
        d.write32(0x0080_0000, 9);
        // Right behind the two writes the read would get there before the AICA has taken
        // the second (hil/tests/aica_raw): let them drain first.
        d.advance(10_000);
        assert_eq!(d.read32(0x00A0_0000), 9, "AICA RAM mirrors every 2 MB");
        assert_eq!(d.read32(0x0270_0400), 3, "the G2 area again from 0x0270_0000");
        assert_eq!(d.read32(0x0070_8400), 3, "the registers every 0x8000");
    }

    /// PVR-DMA registers as `hil/tests/pvr_dma` writes them, and a start at cycle `now`.
    fn pd_start(d: &mut Dreamcast, now: u64, stap: u32, star: u32, len: u32, dir: u32) {
        use crate::pvr_dma as pd;
        d.advance(now);
        d.write32(pd::EN, 0);
        d.write32(holly::BASE + holly::ISTNRM, 1 << holly::nrm::PVR_DMA_END);
        d.write32(pd::APRO, 0x6702_007F);
        d.write32(pd::STAP, stap);
        d.write32(pd::STAR, star);
        d.write32(pd::LEN, len);
        d.write32(pd::DIR, dir);
        d.write32(pd::TSEL, 0);
        d.write32(pd::EN, 1);
        d.write32(pd::ST, 1);
    }

    fn pd_ended(d: &Dreamcast) -> bool {
        d.intc.read(holly::ISTNRM) & 1 << holly::nrm::PVR_DMA_END != 0
    }

    #[test]
    fn pvr_dma_copies_ram_to_texture_memory_by_either_path_and_back() {
        use crate::pvr_dma as pd;
        let mut d = Dreamcast::new();
        for i in 0..256u32 {
            d.write32(0x0CC1_0000 + 4 * i, 0x9E37_79B9u32.wrapping_mul(i + 1));
        }
        pd_start(&mut d, 1000, 0x0460_0000, 0x0CC1_0000, 1024, 0);
        let end = d.pd.copy.unwrap().ends();
        assert_eq!(d.read32(pd::ST), 1);
        assert_ne!(d.read32(0x0460_0000), 0x9E37_79B9, "the data moves at the end");
        d.advance(end - 1);
        assert!(!pd_ended(&d) && d.read32(pd::ST) == 1);
        let end = d.pd.copy.unwrap().ends(); // (the reads above slowed it)
        // A read that reaches SB_PDST at the end sees it done, before the clock gets there.
        d.bus_start(end);
        assert_eq!(d.read32(pd::ST), 0);
        d.bus_s = None;
        d.advance(end);
        assert!(pd_ended(&d) && d.read32(pd::ST) == 0 && d.read32(pd::EN) == 1);
        assert_eq!((d.read32(pd::STAPD), d.read32(pd::STARD), d.read32(pd::LEND)), (0x0460_0400, 0x0CC1_0400, 0));
        for i in 0..256u32 {
            assert_eq!(d.read32(0x0460_0000 + 4 * i), 0x9E37_79B9u32.wrapping_mul(i + 1));
        }
        // Back to RAM through the 32-bit path: what the CPU reads there.
        let at = d.now() + 10;
        pd_start(&mut d, at, 0x0530_0000, 0x0CC6_0000, 64, 1);
        let end = d.pd.copy.unwrap().ends();
        d.advance(end);
        assert!(pd_ended(&d));
        for i in 0..16u32 {
            assert_eq!(d.read32(0x0CC6_0000 + 4 * i), d.read32(0x0530_0000 + 4 * i));
        }
    }

    /// Palette RAM goes through the registers' own path, both ways.
    #[test]
    fn pvr_dma_reaches_palette_ram() {
        let mut d = Dreamcast::new();
        d.write32(0x0CC1_0000, 0x1234_5678);
        pd_start(&mut d, 10, 0x005F_9000, 0x0CC1_0000, 32, 0);
        let end = d.pd.copy.unwrap().ends();
        d.advance(end);
        assert_eq!(d.read32(0x005F_9000), 0x1234_5678);
        pd_start(&mut d, end + 10, 0x025F_9000, 0x0CC6_0000, 32, 1);
        let end = d.pd.copy.unwrap().ends();
        d.advance(end);
        assert_eq!(d.read32(0x0CC6_0000), 0x1234_5678, "the image area is the same palette");
    }

    /// A copy into the PVR's registers reaches the devices as the CPU's write would: here
    /// the SPG, given a new place for its H-blank interrupt.
    #[test]
    fn pvr_dma_into_the_registers_reaches_the_devices() {
        // (A copy's addresses are whole 32-byte blocks: from 0x005F_80C0.)
        let base = pvr::PVR_REG_BASE + 0x0C0;
        let mut by_cpu = Dreamcast::new();
        let mut by_dma = Dreamcast::new();
        // The eight registers from there as they are, with SPG_HBLANK_INT (the third) changed.
        for i in 0..8 {
            let v = by_dma.read32(base + 4 * i);
            by_dma.write32(0x0CC1_0000 + 4 * i, v);
        }
        let line = 0x0200_0000; // the H-blank interrupt at pixel 0x200
        by_dma.write32(0x0CC1_0000 + pvr::SPG_HBLANK_INT - 0x0C0, line);
        pd_start(&mut by_dma, 0, base, 0x0CC1_0000, 32, 0);
        let end = by_dma.pd.copy.unwrap().ends();
        by_dma.advance(end);
        // The CPU's write in the same cycle.
        by_cpu.advance(end);
        let before = by_cpu.spg.next_event();
        by_cpu.write32(pvr::PVR_REG_BASE + pvr::SPG_HBLANK_INT, line);
        assert_eq!(by_dma.read32(pvr::PVR_REG_BASE + pvr::SPG_HBLANK_INT), line);
        assert_ne!(by_cpu.spg.next_event(), before);
        assert_eq!(by_dma.spg.next_event(), by_cpu.spg.next_event());
    }

    #[test]
    fn pvr_dma_refuses_addresses_outside_its_range() {
        use crate::pvr_dma as pd;
        let mut d = Dreamcast::new();
        // After a reset SB_PDAPRO's range is empty: the RAM address is refused as it is set.
        d.write32(pd::STAP, 0x0460_0000);
        d.write32(pd::STAR, 0x0CC1_0000);
        assert_eq!(d.intc.read(holly::ISTERR), 1 << holly::err::PVR_DMA_ILLEGAL_ADDRESS);
        d.write32(pd::LEN, 32);
        d.write32(pd::EN, 1);
        d.write32(pd::ST, 1);
        assert_eq!((d.pd.copy, d.read32(pd::ST), d.read8(pd::ST)), (None, 0, 0));
        d.write32(holly::BASE + holly::ISTERR, !0);
        // A PVR-side address outside its areas.
        d.write32(pd::STAP, 0x0800_0000);
        assert_eq!(d.intc.read(holly::ISTERR), 1 << holly::err::PVR_DMA_ILLEGAL_ADDRESS);
        // SB_PDST written with SB_PDEN 0 starts nothing.
        d.write32(holly::BASE + holly::ISTERR, !0);
        d.write32(pd::APRO, 0x6702_007F);
        assert_eq!(d.read32(pd::APRO), 0, "write-only");
        d.write32(pd::STAP, 0x0460_0000);
        d.write32(pd::EN, 0);
        d.write32(pd::ST, 1);
        assert_eq!((d.pd.copy, d.read32(pd::ST), d.intc.read(holly::ISTERR)), (None, 0, 0));
    }

    #[test]
    fn a_pvr_dma_copy_past_its_range_stops_with_an_overrun() {
        use crate::pvr_dma as pd;
        let mut d = Dreamcast::new();
        pd_start(&mut d, 10, 0x0460_0000, 0x0CC1_0000, 32, 0); // (any copy, to set the rest)
        let end = d.pd.copy.unwrap().ends();
        d.advance(end);
        d.write32(holly::BASE + holly::ISTNRM, !0);
        d.write32(pd::APRO, 0x6702_4C4C);
        d.write32(pd::STAR, 0x0CCF_FC00);
        d.write32(pd::LEN, 2048);
        d.write32(pd::ST, 1);
        let end = d.pd.copy.unwrap().ends();
        d.advance(end);
        assert_eq!(d.intc.read(holly::ISTERR), 1 << holly::err::PVR_DMA_OVERRUN);
        assert!(!pd_ended(&d));
        assert_eq!((d.read32(pd::ST), d.read32(pd::STARD), d.read32(pd::LEND)), (0, 0x0CD0_0000, 0x400));
    }

    #[test]
    fn a_pvr_dma_abort_keeps_what_moved() {
        use crate::pvr_dma as pd;
        let mut d = Dreamcast::new();
        for i in 0..8192u32 {
            d.write32(0x0CC1_0000 + 4 * i, i | 0x8000_0000);
        }
        pd_start(&mut d, 10, 0x0460_0000, 0x0CC1_0000, 32768, 0);
        let half = d.pd.copy.unwrap().after(512) + 5;
        d.advance(half);
        d.write32(pd::EN, 0);
        let end = d.pd.copy.unwrap().ends();
        d.advance(end);
        assert!(!pd_ended(&d) && d.read32(pd::ST) == 0 && d.read32(pd::EN) == 0);
        assert_eq!((d.read32(pd::STAPD), d.read32(pd::LEND)), (0x0460_0000 + 513 * 32, 32768 - 513 * 32));
        assert_eq!(d.read32(0x0460_0000 + 513 * 32 - 4), 513 * 8 - 1 | 0x8000_0000);
        assert_ne!(d.read32(0x0460_0000 + 513 * 32), 513 * 8 | 0x8000_0000);
    }

    /// A CPU read of texture memory while a copy runs makes it later; one of RAM does not.
    #[test]
    fn cpu_accesses_to_the_pvr_side_slow_a_pvr_dma_copy() {
        let mut d = Dreamcast::new();
        pd_start(&mut d, 10, 0x0460_0000, 0x0CC1_0000, 4096, 1);
        let end = d.pd.copy.unwrap().ends();
        d.read32(0x0CC0_0000);
        assert_eq!((d.pd.copy.unwrap().ends(), d.read_held()), (end, 0));
        d.read32(0x0470_0000);
        use crate::pvr_dma::slow;
        assert_eq!(d.read_held(), slow::VRAM_READ[1].cpu, "the CPU's read waits too");
        assert_eq!(d.bus_ready(0x0470_0000, 4, true, 20), 20 + slow::VRAM_WRITE[1].cpu, "a write waits to start");
        d.write32(0x0470_0000, 0);
        d.read32(0x005F_8000);
        assert_eq!(d.pd.copy.unwrap().ends(), end + slow::VRAM_READ[1].copy + slow::VRAM_WRITE[1].copy + slow::PVR_REG_READ[1].copy);
    }

    /// G2 DMA reaches the Broadband Adapter's packet buffer both ways, as KOS sends and
    /// receives long frames.
    #[test]
    fn g2_dma_to_and_from_the_broadband_adapter() {
        let mut d = Dreamcast::new();
        d.bba = Some(crate::bba::Bba::new([2, 0, 0, 0, 0, 1], None));
        let dma = |d: &mut Dreamcast, sys: u32, dir: u32| {
            let base = SB_G2_BASE + 0x20;
            for (o, v) in [(g2::STAG, 0x0184_6000), (g2::STAR, sys), (g2::LEN, 0x8000_0040), (g2::DIR, dir), (g2::TSEL, 0), (g2::EN, 1), (g2::ST, 1)] {
                d.write32(base + o, v);
            }
            d.advance(d.now + 100_000);
            assert_eq!(d.read32(base + g2::ST), 0);
        };
        for i in 0..16 {
            d.write32(0x0C01_0000 + 4 * i, 0x1111_1111 * i);
        }
        dma(&mut d, 0x0C01_0000, 0);
        assert_eq!(d.read32(0x0184_6004), 0x1111_1111);
        assert_eq!(d.bba.as_ref().unwrap().sram()[0x6000 + 60..][..4], 0xFFFF_FFFFu32.to_le_bytes());
        dma(&mut d, 0x0C02_0000, 1);
        for i in 0..16 {
            assert_eq!(d.read32(0x0C02_0000 + 4 * i), 0x1111_1111 * i);
        }
    }
}
