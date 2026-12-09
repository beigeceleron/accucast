//! SH7750 interrupt controller: the on-chip sources, their priority registers
//! (`IPRA`, `IPRB`, `IPRC`) and the rule that picks the interrupt the CPU takes.
//!
//! Peripherals (the TMU, later the DMAC, SCIF...) call [`Intc::raise`] and
//! [`Intc::clear`] as their status bits change; the machine loop calls
//! [`Intc::poll`] between instructions and, if it returns a code, hands it to
//! [`super::Cpu::enter_interrupt`]. The Holly ASIC arrives on the IRL pins, so
//! its `(priority, INTEVT)` pair is passed in as `irl`.
//!
//! Modelled from the manual; the `i_*` scenarios of `hil/exc_suite.sh` check the
//! TMU1 part on the console (priority field, `IMASK` comparison, `BL`, level 0).
//! The order between two sources of equal priority is a guess (table order).

/// One on-chip interrupt source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub name: &'static str,
    pub intevt: u32,
    /// Which priority register (0 = IPRA, 1 = IPRB, 2 = IPRC) and the field's low bit.
    pub reg: u8,
    pub shift: u8,
}

const fn s(name: &'static str, intevt: u32, reg: u8, shift: u8) -> Source {
    Source { name, intevt, reg, shift }
}

/// The on-chip sources, in the order used to break ties between equal priorities.
pub const SOURCES: [Source; 22] = [
    s("TMU0", 0x400, 0, 12),
    s("TMU1", 0x420, 0, 8),
    s("TMU2", 0x440, 0, 4),
    s("TMU2_TICPI", 0x460, 0, 4),
    s("RTC_ATI", 0x480, 0, 0),
    s("RTC_PRI", 0x4A0, 0, 0),
    s("RTC_CUI", 0x4C0, 0, 0),
    s("SCI1_ERI", 0x4E0, 1, 4),
    s("SCI1_RXI", 0x500, 1, 4),
    s("SCI1_TXI", 0x520, 1, 4),
    s("SCI1_TEI", 0x540, 1, 4),
    s("WDT", 0x560, 1, 12),
    s("REF_RCMI", 0x580, 1, 8),
    s("REF_ROVI", 0x5A0, 1, 8),
    s("HUDI", 0x600, 2, 0),
    s("GPIO", 0x620, 2, 12),
    s("DMAC_DMTE0", 0x640, 2, 8),
    s("DMAC_DMTE1", 0x660, 2, 8),
    s("DMAC_DMTE2", 0x680, 2, 8),
    s("DMAC_DMTE3", 0x6A0, 2, 8),
    s("DMAC_DMAE", 0x6C0, 2, 8),
    s("SCIF", 0x700, 2, 4),
];

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Intc {
    /// `IPRA` (0xFFD00004), `IPRB` (0xFFD00008), `IPRC` (0xFFD0000C): four 4-bit priorities each.
    pub ipr: [u16; 3],
    pending: u32,
}

impl Intc {
    pub fn new() -> Self {
        Self::default()
    }

    /// Index of the source with this `INTEVT`.
    pub fn index(intevt: u32) -> Option<usize> {
        SOURCES.iter().position(|s| s.intevt == intevt)
    }

    pub fn raise(&mut self, intevt: u32) {
        if let Some(i) = Self::index(intevt) {
            self.pending |= 1 << i;
        }
    }

    pub fn clear(&mut self, intevt: u32) {
        if let Some(i) = Self::index(intevt) {
            self.pending &= !(1 << i);
        }
    }

    pub fn is_pending(&self, intevt: u32) -> bool {
        Self::index(intevt).is_some_and(|i| self.pending >> i & 1 != 0)
    }

    /// Priority (0-15) the registers give a source.
    pub fn priority(&self, src: &Source) -> u32 {
        u32::from(self.ipr[src.reg as usize] >> src.shift) & 15
    }

    /// The interrupt the CPU should take now, as `(priority, INTEVT)`: the highest
    /// priority among the pending on-chip sources and `irl` (the IRL pins, which
    /// win a tie), counting only those above `imask`. Priority 0 is never taken.
    pub fn poll(&self, imask: u32, irl: Option<(u32, u32)>) -> Option<(u32, u32)> {
        let mut best = irl.filter(|&(p, _)| p > imask);
        // Called before every instruction: nothing pending is the common case.
        if self.pending == 0 {
            return best;
        }
        for (i, src) in SOURCES.iter().enumerate() {
            if self.pending >> i & 1 == 0 {
                continue;
            }
            let p = self.priority(src);
            if p > imask && best.is_none_or(|(bp, _)| p > bp) {
                best = Some((p, src.intevt));
            }
        }
        best
    }
}
