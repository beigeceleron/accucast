//! The memory management unit: MMUCR, PTEH, PTEL, PTEA and TTB, the 64-entry UTLB and the
//! 4-entry ITLB, `LDTLB`, and the arrays' memory-mapped faces (SH7750 hardware manual
//! section 3). This is the tables and what an access finds in them; the bus
//! ([`super::cache::CacheBus`]) asks before each access to an address that is translated
//! and reaches memory and the caches with the answer, the CPU takes the exceptions.
//!
//! As the manual has it (and as the console does where `hil/tests/mmu_timing` and
//! `hil/tests/itlb_timing` looked: the ITLB filled from the UTLB by true LRU, PTEH and
//! TEA on a miss, the arrays read back):
//!
//! - With `MMUCR.AT` set, addresses in P0/U0 (`0x0000_0000`-`0x7FFF_FFFF`) and P3
//!   (`0xC000_0000`-`0xDFFF_FFFF`) are translated, and so is the address a store queue is
//!   sent to by `PREF` (`0xE000_0000`-`0xE3FF_FFFF`: the page's physical address in place
//!   of QACR's bits). P1, P2 and P4 are not.
//! - An entry matches when it is valid, its VPN equals the address's over the bits its
//!   page size leaves (1 KB, 4 KB, 64 KB, 1 MB), and its ASID equals PTEH's, unless the
//!   page is shared (`SH`) or `MMUCR.SV` is set and the CPU is in privileged mode. Two
//!   matches are a multiple hit.
//! - A data access looks in the UTLB. No match: TLB miss. Protection by `PR`: its low bit
//!   allows writes, its high bit user mode (0: privileged mode reads; 1: privileged mode
//!   reads and writes; 2: both modes read; 3: both read and write). A write to a page
//!   whose dirty bit is clear: initial page write.
//! - A fetch looks in the ITLB; when nothing matches there the UTLB is searched and what
//!   it has is copied into the ITLB entry `MMUCR.LRUI` names; else TLB miss. An ITLB
//!   entry keeps one protection bit (the UTLB's upper): clear, user mode may not fetch.
//! - `MMUCR.URC` counts up at each search of the UTLB, back to 0 from `URB` (when that is
//!   not 0) or from 63; `LDTLB` writes PTEH, PTEL and PTEA to the entry it names.
//!   `MMUCR.TI`, written as 1, clears every valid bit and reads 0.
//! - The arrays: ITLB address array `0xF200_0000` (entry in address bits 9:8), data array
//!   1 `0xF300_0000`, data array 2 `0xF380_0000`; UTLB address array `0xF600_0000` (entry
//!   in bits 13:8; with bit 7 set a write is associative: it goes to the entry that
//!   matches the VPN written, in both TLBs, and nowhere if none does), data array 1
//!   `0xF700_0000`, data array 2 `0xF780_0000`.
//!
//! What the manual does not say, measured (`hil/tests/mmu_timing`, `hil/tests/itlb_timing`):
//! URC counts once for each translated data access, not for an ITLB refill; a data access
//! that hits the UTLB takes no more time than one that is not translated; an ITLB refill
//! costs 7 cycles (`Bsc::itlb_refill`), and so does the search before an instruction TLB
//! miss; the arrays are slow (`Bsc::array`).

pub const PTEH: u32 = 0xFF00_0000;
pub const PTEL: u32 = 0xFF00_0004;
pub const TTB: u32 = 0xFF00_0008;
pub const MMUCR: u32 = 0xFF00_0010;
pub const PTEA: u32 = 0xFF00_0034;

pub mod mmucr {
    pub const AT: u32 = 1;
    pub const TI: u32 = 1 << 2;
    pub const SV: u32 = 1 << 8;
    pub const SQMD: u32 = 1 << 9;
    pub const URC_SHIFT: u32 = 10;
    pub const URB_SHIFT: u32 = 18;
    pub const LRUI_SHIFT: u32 = 26;
    /// The bits that are kept.
    pub const MASK: u32 = 0xFCFC_FF05;
}

/// One entry of either TLB. `vpn` and `ppn` are addresses (bits 31:10 and 28:10 in place).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub vpn: u32,
    pub asid: u8,
    pub v: bool,
    pub ppn: u32,
    /// The page size: 1 KB, 4 KB, 64 KB, 1 MB.
    pub sz: u8,
    pub pr: u8,
    pub c: bool,
    pub d: bool,
    pub sh: bool,
    pub wt: bool,
    pub sa: u8,
    pub tc: bool,
}

impl Entry {
    /// The address bits within the page.
    pub fn mask(&self) -> u32 {
        [0x3FF, 0xFFF, 0xFFFF, 0xF_FFFF][self.sz as usize]
    }

    /// From PTEL's layout (data array 1's): PPN 28:10, V 8, SZ 7 and 4, PR 6:5, C 3, D 2,
    /// SH 1, WT 0.
    fn set_data1(&mut self, v: u32) {
        self.ppn = v & 0x1FFF_FC00;
        self.v = v & 0x100 != 0;
        self.sz = ((v >> 6 & 2) | (v >> 4 & 1)) as u8;
        self.pr = (v >> 5 & 3) as u8;
        self.c = v & 8 != 0;
        self.d = v & 4 != 0;
        self.sh = v & 2 != 0;
        self.wt = v & 1 != 0;
    }

    fn data1(&self) -> u32 {
        self.ppn | (self.v as u32) << 8 | (self.sz as u32 & 2) << 6 | (self.pr as u32) << 5 | (self.sz as u32 & 1) << 4
            | (self.c as u32) << 3 | (self.d as u32) << 2 | (self.sh as u32) << 1 | self.wt as u32
    }

    fn set_data2(&mut self, v: u32) {
        self.sa = (v & 7) as u8;
        self.tc = v & 8 != 0;
    }

    fn data2(&self) -> u32 {
        self.sa as u32 | (self.tc as u32) << 3
    }
}

/// What an access finds: the physical address is `base | (address & mask)`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    pub base: u32,
    pub mask: u32,
    /// The page's data goes through the caches, and writes go through to memory.
    pub c: bool,
    pub wt: bool,
}

impl Page {
    pub fn phys(&self, a: u32) -> u32 {
        self.base | (a & self.mask)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Miss,
    Protection,
    InitialWrite,
    Multiple,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Fetch,
    Read,
    Write,
    /// Whether there is a page to read, with nothing counted and nothing set for an
    /// exception (PREF of an address that is not a store queue's raises none).
    Probe,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Mmu {
    pub pteh: u32,
    pub ptel: u32,
    pub ptea: u32,
    pub ttb: u32,
    pub mmucr: u32,
    #[serde(with = "crate::state::arr")]
    pub utlb: [Entry; 64],
    pub itlb: [Entry; 4],
    /// The page of the last data access that found one, and the entry: looked at first
    /// (an access is asked about twice: for its exceptions, then for its address).
    last: Option<(u32, u8)>,
}

impl Default for Mmu {
    fn default() -> Self {
        Self::new()
    }
}

impl Mmu {
    pub fn new() -> Self {
        Self { pteh: 0, ptel: 0, ptea: 0, ttb: 0, mmucr: 0, utlb: [Entry::default(); 64], itlb: [Entry::default(); 4], last: None }
    }

    /// Address translation is on.
    #[inline(always)]
    pub fn on(&self) -> bool {
        self.mmucr & mmucr::AT != 0
    }

    /// `a` is in an area that is translated when translation is on (P0/U0, P3).
    #[inline(always)]
    pub fn area(a: u32) -> bool {
        a >> 31 == 0 || a >> 29 == 6
    }

    fn matches(&self, e: &Entry, a: u32, md: bool) -> bool {
        e.v && (e.vpn ^ a) & !e.mask() & 0xFFFF_FC00 == 0 && (e.sh || (md && self.mmucr & mmucr::SV != 0) || e.asid == self.pteh as u8)
    }

    /// The one entry of `tlb` that matches `a`.
    fn find(&self, tlb: &[Entry], a: u32, md: bool) -> Result<Option<usize>, Fault> {
        let mut hit = None;
        for (i, e) in tlb.iter().enumerate() {
            if self.matches(e, a, md) {
                if hit.is_some() {
                    return Err(Fault::Multiple);
                }
                hit = Some(i);
            }
        }
        Ok(hit)
    }

    /// URC's step. Measured on the console (`hil/tests/mmu_timing`, "S urc" lines): one
    /// for each load, store, OCBP, OCBWB or MOVCA.L that is translated, for each store to
    /// a store queue's address and each PREF of one while translation is on; none for a
    /// PREF of memory, a fetch (whether or not the ITLB has to be filled from the UTLB),
    /// an access that raises a TLB miss, a protection violation or an address error, or
    /// LDTLB. It runs from 0 to URB - 1.
    pub(super) fn count(&mut self) {
        let (urc, urb) = (self.mmucr >> mmucr::URC_SHIFT & 63, self.mmucr >> mmucr::URB_SHIFT & 63);
        let next = if urc == 63 || (urb > 0 && urc + 1 == urb) { 0 } else { urc + 1 };
        self.mmucr = self.mmucr & !(63 << mmucr::URC_SHIFT) | next << mmucr::URC_SHIFT;
    }

    fn page(e: &Entry) -> Page {
        Page { base: e.ppn & !e.mask(), mask: e.mask(), c: e.c, wt: e.wt }
    }

    /// A data access to `a` (in a translated area, translation on): the page, or the
    /// exception. `md`: privileged mode. The search counts in URC.
    pub fn data(&mut self, a: u32, write: bool, md: bool) -> Result<Page, Fault> {
        let i = self.find(&self.utlb, a, md)?.ok_or(Fault::Miss)?;
        let e = self.utlb[i];
        if !((md || e.pr & 2 != 0) && (!write || e.pr & 1 != 0)) {
            return Err(Fault::Protection);
        }
        if write && !e.d {
            return Err(Fault::InitialWrite);
        }
        self.count();
        self.last = Some((a & !e.mask(), i as u8));
        Ok(Self::page(&e))
    }

    /// The page a data access to `a` goes to, with nothing counted or raised: for the
    /// access [`Mmu::data`] has allowed.
    pub fn data_page(&self, a: u32, md: bool) -> Option<Page> {
        if let Some((page, i)) = self.last {
            let e = &self.utlb[i as usize];
            if page == a & !e.mask() && self.matches(e, a, md) {
                return Some(Self::page(e));
            }
        }
        self.find(&self.utlb, a, md).ok().flatten().map(|i| Self::page(&self.utlb[i]))
    }

    /// A fetch from `a`: the page, or the exception. An ITLB miss the UTLB answers fills
    /// the ITLB entry LRUI names, and sets `refilled`, whether or not the entry then
    /// allows the fetch (the console pays for the refill before a protection violation:
    /// `hil/tests/mmu_user` `fetch_kernel_itlb`).
    pub fn fetch(&mut self, a: u32, md: bool, refilled: &mut bool) -> Result<Page, Fault> {
        *refilled = false;
        let i = match self.find(&self.itlb, a, md)? {
            Some(i) => i,
            None => {
                *refilled = true;
                let u = self.find(&self.utlb, a, md)?.ok_or(Fault::Miss)?;
                let lrui = self.mmucr >> mmucr::LRUI_SHIFT;
                let i = if lrui & 0b111000 == 0b111000 {
                    0
                } else if lrui & 0b100110 == 0b000110 {
                    1
                } else if lrui & 0b010101 == 0b000001 {
                    2
                } else {
                    3
                };
                self.itlb[i] = self.utlb[u];
                // (The entry's address is the fetch's own from bit 10 up, not the page's:
                // the console's ITLB address array reads 00108100 after a fetch from
                // 00108000 in a megabyte page at 00100000.)
                self.itlb[i].vpn = a & 0xFFFF_FC00;
                i
            }
        };
        let e = self.itlb[i];
        if !md && e.pr & 2 == 0 {
            return Err(Fault::Protection);
        }
        // The entry used is now the most recent.
        let (clear, set) = [(0b111000, 0), (0b000110, 0b100000), (0b000001, 0b010100), (0, 0b001011)][i];
        let lrui = (self.mmucr >> mmucr::LRUI_SHIFT) & !clear | set;
        self.mmucr = self.mmucr & !(63 << mmucr::LRUI_SHIFT) | lrui << mmucr::LRUI_SHIFT;
        Ok(Self::page(&e))
    }

    /// The page a fetch from `a` reads, with nothing changed.
    pub fn fetch_page(&self, a: u32, md: bool) -> Option<Page> {
        let i = self.find(&self.itlb, a, md).ok().flatten()?;
        Some(Self::page(&self.itlb[i]))
    }

    /// The exception's page number, for PTEH.
    pub fn fault_at(&mut self, a: u32) {
        self.pteh = self.pteh & 0x3FF | a & 0xFFFF_FC00;
    }

    /// `LDTLB`: PTEH, PTEL and PTEA into the UTLB entry URC names.
    pub fn ldtlb(&mut self) {
        let e = &mut self.utlb[(self.mmucr >> mmucr::URC_SHIFT & 63) as usize];
        e.vpn = self.pteh & 0xFFFF_FC00;
        e.asid = self.pteh as u8;
        e.set_data1(self.ptel);
        e.set_data2(self.ptea);
        self.last = None;
    }

    /// A register's value; `None` if `w` (a word address) is not one of the MMU's.
    pub fn read_reg(&self, w: u32) -> Option<u32> {
        Some(match w {
            PTEH => self.pteh,
            PTEL => self.ptel,
            TTB => self.ttb,
            MMUCR => self.mmucr,
            PTEA => self.ptea,
            _ => return None,
        })
    }

    /// Write the bytes `mask` selects of `v` to the register at `w`; whether it is one of
    /// the MMU's.
    pub fn write_reg(&mut self, w: u32, v: u32, mask: u32) -> bool {
        let merge = |old: u32| (old & !mask) | (v & mask);
        match w {
            PTEH => self.pteh = merge(self.pteh) & 0xFFFF_FCFF,
            PTEL => self.ptel = merge(self.ptel) & 0x1FFF_FDFF,
            TTB => self.ttb = merge(self.ttb),
            PTEA => self.ptea = merge(self.ptea) & 0xF,
            MMUCR => {
                let new = merge(self.mmucr);
                if new & mmucr::TI != 0 {
                    for e in self.utlb.iter_mut().chain(self.itlb.iter_mut()) {
                        e.v = false;
                    }
                }
                self.mmucr = new & mmucr::MASK & !mmucr::TI;
            }
            _ => return false,
        }
        self.last = None;
        true
    }

    /// Whether `a` is in the TLBs' arrays.
    pub fn is_array(a: u32) -> bool {
        matches!(a >> 24, 0xF2 | 0xF3 | 0xF6 | 0xF7)
    }

    pub fn read_array(&self, a: u32) -> u32 {
        let (i, u) = ((a >> 8 & 3) as usize, (a >> 8 & 63) as usize);
        match (a >> 24, a & 0x80_0000 != 0) {
            (0xF2, _) => self.itlb[i].vpn | (self.itlb[i].v as u32) << 8 | self.itlb[i].asid as u32,
            // (Bit 9 of either data array 1 reads 1 on the console, for every entry that
            // has been written since power-on.)
            (0xF3, false) => self.itlb[i].data1() & !0x25 | 0x200,
            (0xF3, true) => self.itlb[i].data2(),
            (0xF6, _) => self.utlb[u].vpn | (self.utlb[u].d as u32) << 9 | (self.utlb[u].v as u32) << 8 | self.utlb[u].asid as u32,
            (0xF7, false) => self.utlb[u].data1() | 0x200,
            _ => self.utlb[u].data2(),
        }
    }

    /// A write to the arrays. `md` for an associative write's match (always privileged:
    /// the arrays are in P4).
    pub fn write_array(&mut self, a: u32, v: u32) -> Result<(), Fault> {
        let (i, u) = ((a >> 8 & 3) as usize, (a >> 8 & 63) as usize);
        self.last = None;
        match (a >> 24, a & 0x80_0000 != 0) {
            (0xF2, _) => {
                let e = &mut self.itlb[i];
                (e.vpn, e.v, e.asid) = (v & 0xFFFF_FC00, v & 0x100 != 0, v as u8);
            }
            (0xF3, false) => {
                // (An ITLB entry has no dirty or write-through bit, and one protection bit.)
                let e = &mut self.itlb[i];
                e.set_data1(v & !0x25);
            }
            (0xF3, true) => self.itlb[i].set_data2(v),
            (0xF6, _) if a & 0x80 != 0 => {
                // Associative: the entry that holds this page, in each TLB.
                let asid = self.pteh;
                self.pteh = self.pteh & !0xFF | v & 0xFF;
                let (ut, it) = (self.find(&self.utlb, v, true), self.find(&self.itlb, v, true));
                self.pteh = asid;
                if let Some(k) = ut? {
                    (self.utlb[k].d, self.utlb[k].v) = (v & 0x200 != 0, v & 0x100 != 0);
                }
                if let Some(k) = it? {
                    self.itlb[k].v = v & 0x100 != 0;
                }
            }
            (0xF6, _) => {
                let e = &mut self.utlb[u];
                (e.vpn, e.d, e.v, e.asid) = (v & 0xFFFF_FC00, v & 0x200 != 0, v & 0x100 != 0, v as u8);
            }
            (0xF7, false) => self.utlb[u].set_data1(v),
            _ => self.utlb[u].set_data2(v),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KOS's `mmu_page_map_static`: URC and URB to the entry, `LDTLB`, URB below it.
    fn map(m: &mut Mmu, head: u32, virt: u32, phys: u32, sz: u32, pr: u32, c: bool) {
        m.write_reg(MMUCR, head << 18 | head << 10 | mmucr::SQMD | mmucr::AT, !0);
        m.write_reg(PTEH, virt & 0xFFFF_FC00, !0);
        m.write_reg(PTEL, phys & 0x1FFF_FC00 | 0x100 | (sz & 2) << 6 | pr << 5 | (sz & 1) << 4 | (c as u32) << 3 | 4 | 2, !0);
        m.ldtlb();
        m.write_reg(MMUCR, (head - 1) << 18 | mmucr::SQMD | mmucr::AT, !0);
    }

    #[test]
    fn static_pages_as_kos_maps_them() {
        let mut m = Mmu::new();
        assert!(!m.on());
        // (KOS's MMU_KERNEL_RDWR is 1, MMU_KERNEL_RDONLY 0.)
        map(&mut m, 63, 0xE010_0000, 0, 3, 1, false);
        map(&mut m, 62, 0xE000_0000, 0, 3, 1, false);
        map(&mut m, 61, 0x0000_0000, 0x8CE0_0000, 3, 1, true);
        map(&mut m, 60, 0x0010_0000, 0x8CF0_0000, 3, 1, true);
        map(&mut m, 59, 0x1FC0_0000, 0x8CD7_0000, 2, 0, true);
        assert!(m.on());
        assert_eq!(m.mmucr >> 18 & 63, 58);
        assert_eq!(m.utlb[61], Entry { vpn: 0, asid: 0, v: true, ppn: 0x0CE0_0000, sz: 3, pr: 1, c: true, d: true, sh: true, wt: false, sa: 0, tc: false });
        // A megabyte page, a 64 KB one, and nothing between.
        assert_eq!(m.data(0x0001_2344, true, true).map(|p| p.phys(0x0001_2344)), Ok(0x0CE1_2344));
        assert_eq!(m.data(0x001F_FFFC, false, true).map(|p| p.phys(0x001F_FFFC)), Ok(0x0CFF_FFFC));
        assert_eq!(m.data(0x1FC0_FFFF, false, true).map(|p| (p.phys(0x1FC0_FFFF), p.c)), Ok((0x0CD7_FFFF, true)));
        assert_eq!(m.data(0x1FC1_0000, false, true), Err(Fault::Miss));
        assert_eq!(m.data(0x0020_0000, false, true), Err(Fault::Miss));
        // Read-only in privileged mode; nothing for user mode, there or in the RAM.
        assert_eq!(m.data(0x1FC0_0000, true, true), Err(Fault::Protection));
        assert_eq!(m.data(0x1FC0_0000, false, true), Ok(Page { base: 0x0CD7_0000, mask: 0xFFFF, c: true, wt: false }));
        assert_eq!(m.data(0x1FC0_0000, false, false), Err(Fault::Protection));
        assert_eq!(m.data(0x0000_0000, false, false), Err(Fault::Protection));
        // The store queues' pages.
        assert_eq!(m.data(0xE012_3440, true, true).map(|p| p.phys(0xE012_3440)), Ok(0x0002_3440));
        // What an access was allowed is there to ask for again, with nothing counted.
        let urc = m.mmucr >> 10 & 63;
        assert_eq!(m.data_page(0x0001_2344, true).map(|p| p.phys(0x0001_2344)), Some(0x0CE1_2344));
        assert_eq!(m.data_page(0x0020_0000, true), None);
        assert_eq!(m.mmucr >> 10 & 63, urc);
    }

    #[test]
    fn urc_counts_searches_up_to_urb() {
        let mut m = Mmu::new();
        // A page at 0 in entry 63 (out of URC's way); searches that find it count, one
        // that finds none (the console's miss) does not.
        m.write_array(0xF600_3F00, 0x300).unwrap();
        m.write_array(0xF700_3F00, 0x0C00_0000 | 0x100 | 1 << 5 | 1 << 4 | 4).unwrap();
        m.write_reg(MMUCR, 3 << 18 | mmucr::AT, !0);
        let urc = |m: &Mmu| m.mmucr >> 10 & 63;
        for want in [1, 2, 0, 1, 2, 0] {
            assert!(m.data(0, false, true).is_ok());
            assert_eq!(m.data(0x0100_0000, false, true), Err(Fault::Miss));
            assert_eq!(urc(&m), want);
        }
        m.write_reg(MMUCR, 62 << 10 | mmucr::AT, !0);
        let _ = m.data(0, false, true);
        assert_eq!(urc(&m), 63);
        let _ = m.data(0, false, true);
        assert_eq!(urc(&m), 0);
    }

    #[test]
    fn asid_shared_pages_and_single_virtual_mode() {
        let mut m = Mmu::new();
        m.write_reg(MMUCR, mmucr::AT, !0);
        m.write_array(0xF600_0000, 0x0040_0000 | 0x300 | 7).unwrap();
        m.write_array(0xF700_0000, 0x0C00_0000 | 0x100 | 3 << 5 | 1 << 4 | 4).unwrap();
        assert_eq!(m.read_array(0xF600_0000), 0x0040_0307);
        assert_eq!(m.read_array(0xF700_0000), 0x0C00_0374);
        assert_eq!(m.data(0x0040_0FFC, false, false), Err(Fault::Miss));
        m.write_reg(PTEH, 7, 0xFF);
        assert_eq!(m.data(0x0040_0FFC, false, false).map(|p| p.phys(0x0040_0FFC)), Ok(0x0C00_0FFC));
        assert_eq!(m.data(0x0040_1000, false, false), Err(Fault::Miss));
        m.write_reg(PTEH, 8, 0xFF);
        m.write_reg(MMUCR, mmucr::SV | mmucr::AT, !0);
        assert!(m.data(0x0040_0000, false, true).is_ok());
        assert_eq!(m.data(0x0040_0000, false, false), Err(Fault::Miss));
        // A second entry for the page: a multiple hit.
        m.write_array(0xF600_0100, 0x0040_0000 | 0x100 | 7).unwrap();
        m.write_array(0xF700_0100, 0x0D00_0000 | 0x100 | 3 << 5 | 1 << 4 | 2).unwrap();
        assert_eq!(m.data(0x0040_0000, false, true), Err(Fault::Multiple));
        // Not dirty: the first write says so; the associative write sets the bit.
        m.write_array(0xF600_0000, 0).unwrap();
        assert_eq!(m.data(0x0040_0000, true, true), Err(Fault::InitialWrite));
        m.write_array(0xF600_0080, 0x0040_0000 | 0x300 | 7).unwrap();
        assert!(m.utlb[1].d && m.utlb[1].v && !m.utlb[0].v);
        assert!(m.data(0x0040_0000, true, true).is_ok());
        // TI clears every valid bit and reads 0.
        m.write_reg(MMUCR, mmucr::TI | mmucr::AT, !0);
        assert_eq!(m.mmucr & mmucr::TI, 0);
        assert_eq!(m.data(0x0040_0000, false, true), Err(Fault::Miss));
    }

    #[test]
    fn fetches_fill_the_itlb_by_lrui() {
        let mut m = Mmu::new();
        m.write_reg(MMUCR, mmucr::AT, !0);
        for k in 0..6u32 {
            m.write_array(0xF600_0000 | k << 8, k << 12 | 0x100).unwrap();
            m.write_array(0xF700_0000 | k << 8, 0x0C00_0000 | k << 12 | 0x100 | (if k == 5 { 0 } else { 2 }) << 5 | 1 << 4 | 8).unwrap();
        }
        let lrui = |m: &Mmu| m.mmucr >> 26;
        // LRUI 0 has entry 3 the oldest, then 2, 1 and 0; then 3 again.
        for (k, entry) in [(0u32, 3usize), (1, 2), (2, 1), (3, 0), (4, 3)] {
            let mut refilled = false;
            let got = m.fetch(k << 12 | 0x10, true, &mut refilled).map(|p| p.phys(k << 12 | 0x10));
            assert_eq!((got, refilled), (Ok(0x0C00_0010 | k << 12), true), "page {k}");
            assert_eq!(m.itlb[entry].vpn, k << 12, "page {k} in entry {entry}, LRUI {:06b}", lrui(&m));
        }
        // A hit changes no entry, and is not a refill.
        let before = m.itlb;
        let mut refilled = true;
        assert!(m.fetch(0x2000, true, &mut refilled).is_ok());
        assert!(!refilled);
        assert_eq!(m.itlb, before);
        assert_eq!(m.fetch_page(0x2000, true).map(|p| p.base), Some(0x0C00_2000));
        assert_eq!(m.fetch_page(0x0000, true), None);
        // User mode needs the upper protection bit; nothing mapped is a miss.
        // A refill that the entry's protection then refuses is still a refill.
        assert_eq!(m.fetch(0x5000, false, &mut refilled), Err(Fault::Protection));
        assert!(refilled);
        assert_eq!(m.fetch(0x5000, false, &mut refilled), Err(Fault::Protection));
        assert!(!refilled);
        assert!(m.fetch(0x4000, false, &mut refilled).is_ok());
        assert_eq!(m.fetch(0x9000, true, &mut refilled), Err(Fault::Miss));
        assert_eq!(m.read_array(0xF300_0000 | 3 << 8) & 0x25, 0);
        m.fault_at(0x1234_5678);
        assert_eq!(m.pteh, 0x1234_5400);
    }
}
