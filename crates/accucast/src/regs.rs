//! The console's registers at a moment, for the window's Registers tab
//! (`gui/registers.rs`).
//!
//! [`Registers::of`] reads them off the machine: the CPU's and the FPU's, and a choice of
//! the hardware's by name. Everything is read as stored or through a `&self` method, never
//! through the bus, so reading reaches nothing the console computes with (no read
//! side effect, no counter, no cache). The newest reading is kept ([`publish`]) for a
//! reader that asks whether there is one newer than it has ([`newer`]): a real-time run
//! publishes with its counters ([`crate::perf::EVERY`]) and when it ends, and the window
//! asks for one while the console is paused, which is then exactly where it stopped.

use accucast_core::machine::Machine;
use accucast_core::pvr_regs as pvr;
use accucast_pvr::system::System;
use std::sync::Mutex;

/// Hardware registers under one heading: each a name and its value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub name: &'static str,
    pub regs: Vec<(&'static str, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registers {
    /// The CPU cycle and step they are of.
    pub cycles: u64,
    pub steps: u64,
    pub pc: u32,
    pub pr: u32,
    pub sr: u32,
    pub gbr: u32,
    pub vbr: u32,
    pub mach: u32,
    pub macl: u32,
    pub ssr: u32,
    pub spc: u32,
    pub sgr: u32,
    pub dbr: u32,
    /// R0-R15 of the bank in use, and R0-R7 of the other.
    pub r: [u32; 16],
    pub r_bank: [u32; 8],
    pub fpscr: u32,
    pub fpul: u32,
    /// FR0-15, then XF0-15, as FPSCR.FR has them now.
    pub fr: [u32; 16],
    pub xf: [u32; 16],
    pub sleeping: bool,
    /// The raster: the line of its field, and whether that is an interlaced frame's
    /// second field.
    pub line: (u64, bool),
    pub groups: Vec<Group>,
}

/// The PVR's registers shown, by their names.
const PVR: [(&str, u32); 34] = [
    ("FB_R_CTRL", pvr::FB_R_CTRL),
    ("FB_R_SOF1", pvr::FB_R_SOF1),
    ("FB_R_SOF2", pvr::FB_R_SOF2),
    ("FB_R_SIZE", pvr::FB_R_SIZE),
    ("FB_W_CTRL", pvr::FB_W_CTRL),
    ("FB_W_SOF1", pvr::FB_W_SOF1),
    ("FB_W_SOF2", pvr::FB_W_SOF2),
    ("FB_W_LINESTRIDE", pvr::FB_W_LINESTRIDE),
    ("FB_X_CLIP", pvr::FB_X_CLIP),
    ("FB_Y_CLIP", pvr::FB_Y_CLIP),
    ("VO_CONTROL", pvr::VO_CONTROL),
    ("VO_STARTX", pvr::VO_STARTX),
    ("VO_STARTY", pvr::VO_STARTY),
    ("VO_BORDER_COL", pvr::VO_BORDER_COL),
    ("SCALER_CTL", pvr::SCALER_CTL),
    ("SPG_CONTROL", pvr::SPG_CONTROL),
    ("SPG_LOAD", pvr::SPG_LOAD),
    ("SPG_HBLANK", pvr::SPG_HBLANK),
    ("SPG_VBLANK", pvr::SPG_VBLANK),
    ("SPG_HBLANK_INT", pvr::SPG_HBLANK_INT),
    ("SPG_VBLANK_INT", pvr::SPG_VBLANK_INT),
    ("PARAM_BASE", pvr::PARAM_BASE),
    ("REGION_BASE", pvr::REGION_BASE),
    ("TA_OL_BASE", pvr::TA_OL_BASE),
    ("TA_OL_LIMIT", pvr::TA_OL_LIMIT),
    ("TA_ISP_BASE", pvr::TA_ISP_BASE),
    ("TA_ISP_LIMIT", pvr::TA_ISP_LIMIT),
    ("TA_NEXT_OPB", pvr::TA_NEXT_OPB),
    ("TA_ISP_CURRENT", pvr::TA_ISP_CURRENT),
    ("TA_GLOB_TILE_CLIP", pvr::TA_GLOB_TILE_CLIP),
    ("TA_ALLOC_CTRL", pvr::TA_ALLOC_CTRL),
    ("FPU_PARAM_CFG", pvr::FPU_PARAM_CFG),
    ("TEXT_CONTROL", pvr::TEXT_CONTROL),
    ("PAL_RAM_CTRL", pvr::PAL_RAM_CTRL),
];

impl Registers {
    /// The registers of `m` as they are now.
    pub fn of(m: &mut Machine<System>) -> Self {
        use accucast_core::holly;
        let c = &m.cpu;
        let fr = (c.fpscr & accucast_core::sh4::fpscr::FR != 0) as usize;
        let mut r = Registers {
            cycles: m.cycles,
            steps: m.steps,
            pc: c.pc,
            pr: c.pr,
            sr: c.sr,
            gbr: c.gbr,
            vbr: c.vbr,
            mach: c.mach,
            macl: c.macl,
            ssr: c.ssr,
            spc: c.spc,
            sgr: c.sgr,
            dbr: c.dbr,
            r: c.r,
            r_bank: c.r_bank,
            fpscr: c.fpscr,
            fpul: c.fpul,
            fr: c.fp[fr],
            xf: c.fp[1 - fr],
            sleeping: c.sleeping,
            line: (0, false),
            groups: Vec::new(),
        };
        let exceptions = vec![("EXPEVT", c.expevt), ("INTEVT", c.intevt), ("TRA", c.tra), ("TEA", c.tea)];
        let mmu = &m.bus.mmu;
        let memory = vec![("CCR", m.bus.ccr()), ("MMUCR", mmu.mmucr), ("PTEH", mmu.pteh), ("PTEL", mmu.ptel), ("TTB", mmu.ttb)];
        let now = m.cycles;
        let sys = m.mem();
        r.line = sys.dc.spg.field_line_at(now);
        let i = &sys.dc.intc;
        let interrupts = [("ISTNRM", holly::ISTNRM), ("ISTEXT", holly::ISTEXT), ("ISTERR", holly::ISTERR), ("IML2NRM", holly::IML2NRM), ("IML4NRM", holly::IML4NRM), ("IML6NRM", holly::IML6NRM)];
        r.groups = vec![
            Group { name: "Exceptions", regs: exceptions },
            Group { name: "Caches and MMU", regs: memory },
            Group { name: "Holly interrupts", regs: interrupts.iter().map(|&(n, off)| (n, i.read(off))).collect() },
            Group { name: "PVR", regs: PVR.iter().map(|&(n, off)| (n, sys.reg(off))).collect() },
        ];
        r
    }
}

/// The newest reading, and its number (0: none yet).
static LATEST: Mutex<(u64, Option<Registers>)> = Mutex::new((0, None));

/// Keep `r` as the newest reading.
pub fn publish(r: Registers) {
    let mut l = LATEST.lock().unwrap_or_else(|e| e.into_inner());
    *l = (l.0 + 1, Some(r));
}

/// The newest reading and its number, if it is not number `have`.
pub fn newer(have: u64) -> Option<(u64, Registers)> {
    let l = LATEST.lock().unwrap_or_else(|e| e.into_inner());
    l.1.as_ref().filter(|_| l.0 != have).map(|r| (l.0, r.clone()))
}
