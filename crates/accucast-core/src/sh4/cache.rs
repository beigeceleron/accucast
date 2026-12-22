//! SH-4 instruction and operand caches (behaviour only).
//!
//! [`CacheBus`] sits between the interpreter and physical memory. It decodes
//! the virtual address space (P0/U0, P1, P2, P3, P4), runs the I-cache and
//! O-cache as real state (tags, valid and dirty bits, line data), implements
//! `CCR` (enables, write policy, `OCI`/`ICI`, `ORA`, `OIX`, `IIX`), the cache
//! control instructions, and the memory-mapped address and data arrays.
//!
//! There is no timing here and no MMU: P0, P1, P2 and P3 all map to physical
//! `addr & 0x1FFF_FFFF`. Every behaviour that comes from the SH7750 manual or
//! from memory of it rather than from a hardware capture is listed in
//! `docs/sh4-core.md` under "Cache assumptions"; the `cache_suite` on the
//! console (hil/tests/cache_suite) is what settles them.

use super::mmu::{Access, Fault, Mmu, Page};
use super::bsc::{Bsc, Miss, Side};
use super::{Bus, CacheOp};

/// Bytes per cache line (both caches).
pub const LINE: usize = 32;
/// Operand cache lines (16 KB, direct mapped).
pub const OC_LINES: usize = 512;
/// Instruction cache lines (8 KB, direct mapped).
pub const IC_LINES: usize = 256;

/// `CCR` bits (SH7750 section 4).
pub mod ccr {
    pub const OCE: u32 = 1 << 0;
    pub const WT: u32 = 1 << 1;
    pub const CB: u32 = 1 << 2;
    /// Write-only: invalidate the whole operand cache (V and U cleared, no write-back).
    pub const OCI: u32 = 1 << 3;
    pub const ORA: u32 = 1 << 5;
    pub const OIX: u32 = 1 << 7;
    pub const ICE: u32 = 1 << 8;
    /// Write-only: invalidate the whole instruction cache.
    pub const ICI: u32 = 1 << 11;
    pub const IIX: u32 = 1 << 15;
    /// Bits that exist; `OCI` and `ICI` always read as zero.
    pub const MASK: u32 = 0x89AF;
    pub const READ_MASK: u32 = MASK & !(OCI | ICI);
    /// Virtual address of the register.
    pub const ADDR: u32 = 0xFF00_001C;
}

/// Store Queue control registers (SH7750 section 4.7).
pub mod sq {
    pub const QACR0: u32 = 0xFF00_0038;
    pub const QACR1: u32 = 0xFF00_003C;
    /// Only bits 4:2 exist.
    pub const QACR_MASK: u32 = 0x1C;
    pub const BASE: u32 = 0xE000_0000;
    pub const END: u32 = 0xE3FF_FFFF;
    pub fn contains(a: u32) -> bool {
        (BASE..=END).contains(&a)
    }
}

/// Physical memory behind the caches. Addresses are 29-bit physical, except
/// that P4 accesses the cache model does not own (store queues, other control
/// registers, the TLB arrays) arrive with their full 32-bit address.
pub trait PhysMem {
    fn read8(&mut self, a: u32) -> u8;
    fn read16(&mut self, a: u32) -> u16;
    fn read32(&mut self, a: u32) -> u32;
    fn write8(&mut self, a: u32, v: u8);
    fn write16(&mut self, a: u32, v: u16);
    fn write32(&mut self, a: u32, v: u32);
    /// An uncached access of `n` bytes to physical `p` is ready for the bus at cycle `at`:
    /// the first cycle it may start. A device with a queue in front of it holds the CPU
    /// this way (the AICA's G2 path, `crate::aica::bus`); by default nothing holds it.
    fn bus_ready(&mut self, _p: u32, _n: usize, _write: bool, at: u64) -> u64 {
        at
    }
    /// The line at `a` (line aligned) is about to be read with [`PhysMem::read_line`]: a
    /// memory that can asks the host for it now ([`prefetch`]), so that it is there by the
    /// read. Nothing is read or counted.
    fn prefetch_line(&self, _a: u32) {}
    /// Where system RAM (16 MB, physical 0x0C000000 on) is in the host's memory, for
    /// generated code to ask the host for a line ahead of a miss of the operand cache's
    /// ([`prefetch`]); null if it is not plain memory.
    fn ram_base(&self) -> *const u8 {
        std::ptr::null()
    }
    /// A store of `n` bytes (aligned) to `p` in system RAM, which holds nothing up and changes
    /// nothing else: made here, the short way. Whether it was; if not it is
    /// [`PhysMem::write32`]'s and its kin's.
    fn ram_store(&mut self, _p: u32, _n: usize, _v: u32) -> bool {
        false
    }
    /// The access just asked about with [`PhysMem::bus_ready`] starts at cycle `s`; the
    /// read or write itself follows.
    fn bus_start(&mut self, _s: u64) {}
    /// A CH2-DMA of `n` bytes asked for at cycle `t` starts sending (`Some((t, n))`), or
    /// it is done (`None`): what the lines between come by (a recording of the TA's input).
    fn ch2_lines(&mut self, _start: Option<(u64, u32)>) {}
    /// A DMA transfer began: the windows it has the bus in and how long the bus takes to
    /// go back to it after an access between two ([`super::bsc::Bsc::dma_begin`]); taken.
    fn take_dma(&mut self) -> Option<(Vec<(u64, u64)>, Option<u64>)> {
        None
    }
    /// The DMA under way was put back `d` cycles by the CPU's accesses: its end too.
    fn dma_delay(&mut self, _d: u64) {}
    /// Cycles the device held the uncached read just made beyond the bus's usual cost
    /// (the AICA while its own DMA runs); taken, so the next read starts from 0.
    fn read_held(&mut self) -> u64 {
        0
    }
    /// Whether the console has locked up (a bus access that never ends): what, if so.
    fn locked_up(&self) -> Option<&'static str> {
        None
    }
    /// Cache line fill; `a` is line aligned.
    fn read_line(&mut self, a: u32) -> [u8; LINE] {
        let mut d = [0u8; LINE];
        for i in 0..LINE / 4 {
            d[i * 4..i * 4 + 4].copy_from_slice(&self.read32(a + i as u32 * 4).to_le_bytes());
        }
        d
    }
    /// Cache line write-back; `a` is line aligned.
    fn write_line(&mut self, a: u32, d: &[u8; LINE]) {
        for i in 0..LINE / 4 {
            let w = u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
            self.write32(a + i as u32 * 4, w);
        }
    }
    /// The exception registers the on-chip block keeps (TEA, TRA, EXPEVT, INTEVT), as the
    /// machine hands them over between steps: any the program wrote there are put in
    /// `regs`, and the block then holds `regs`.
    fn exchange_cpu_regs(&mut self, _regs: &mut [u32; 4]) {}
    /// Whether the CPU, with SR.IMASK `imask`, has an interrupt to take now (an IRL from
    /// [`PhysMem::irl`] or, with on-chip sources, any of those).
    fn pending(&self, imask: u32) -> bool {
        self.irl(imask).is_some()
    }
    /// The INTEVT code of the interrupt the IRL lines carry from outside the
    /// chip (Holly on the console), if one is asserted above `imask`.
    fn irl(&self, _imask: u32) -> Option<u32> {
        None
    }
    /// The clock: the CPU cycle count, called before every instruction.
    /// Devices behind the bus raise their interrupts from it.
    fn advance(&mut self, _now: u64) {}
    /// A request for the SH-4's DMA channel 2 that a device has made (Holly's
    /// CH2-DMA, started by `SB_C2DST`), if any. [`super::onchip::OnChip`] asks after a
    /// write to the Holly registers and runs it through its DMAC.
    fn take_dreq(&mut self) -> Option<super::dmac::Ch2Request> {
        None
    }
    /// The DMAC has moved `n` bytes of `req` (to `req.dest` onwards).
    fn dreq_done(&mut self, _req: super::dmac::Ch2Request, _n: u32) {}
    /// The CPU cycle at which a device will next raise an interrupt, if one
    /// will: where a sleeping CPU can skip to.
    fn next_event(&self) -> Option<u64> {
        None
    }
    /// How many writes have gone to anything but plain memory. Between two changes of
    /// this count a device raises an interrupt only at [`PhysMem::next_event`], which is
    /// what lets [`crate::machine::Machine::run`] skip the interrupt checks meanwhile.
    /// Memory with no devices behind it can leave it at 0.
    fn io_writes(&self) -> u64 {
        0
    }
}

/// A cache line, one of the host's too (the fast core's generated code finds a line by
/// its address bits times two).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, align(64))]
pub struct Line {
    /// The tag of a valid line, or all ones (what no tag is) while the line is not valid:
    /// valid and the tag in one compare. An address the line holds, if it is one of the
    /// first 512 MB of P0 or of P1 (bits 30 and 29 clear), is the key from bit 10 up
    /// without bit 31: what the fast core's generated code compares
    /// ([`crate::sh4::fast`]'s hit path). Kept by [`Line::rekey`] after any change to
    /// either.
    #[serde(with = "key_state")]
    pub key: u32,
    /// Physical address bits 28:10.
    pub tag: u32,
    pub valid: bool,
    /// "U bit": the line is newer than memory (operand cache only).
    pub dirty: bool,
    #[serde(with = "crate::state::arr")]
    pub data: [u8; LINE],
}

/// Above a valid line's tag in [`CacheBus::ic_ident`]: bits 31:29 of an address in P1 as
/// they are from bit 10 up, so that no valid line's word there is 0.
const IDENT: u32 = 4 << 19;

/// [`Line::key`] in a save state: as states have had it since their first version (a
/// valid line's with bits 31:29 of an address in P1 above the tag), so that a state does
/// not change with what the host keeps for its compare.
mod key_state {
    use serde::{Deserialize, Deserializer, Serializer};

    const P1: u32 = super::IDENT;

    pub fn serialize<S: Serializer>(k: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u32(if *k == u32::MAX { u32::MAX } else { P1 | *k })
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let k = u32::deserialize(d)?;
        Ok(if k == u32::MAX { u32::MAX } else { k & !P1 })
    }
}

impl Line {
    /// A line never valid: for a table of lines that nothing hits.
    pub const NONE: Line = Line { key: u32::MAX, tag: 0, valid: false, dirty: false, data: [0; LINE] };

    /// Bring `key` up to date with `valid` and `tag`.
    #[inline]
    pub fn rekey(&mut self) {
        self.key = if self.valid { self.tag } else { u32::MAX };
    }
}

impl Default for Line {
    fn default() -> Self {
        Self::NONE
    }
}

/// Event counters, for tests and for later timing work.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub ic_hits: u64,
    pub ic_fills: u64,
    /// Operand accesses that hit, and the stores among them.
    pub oc_hits: u64,
    pub oc_store_hits: u64,
    pub oc_fills: u64,
    /// Operand accesses to a cached area that missed: loads, and stores (those that fill
    /// and those that write through without filling).
    pub oc_load_misses: u64,
    pub oc_store_misses: u64,
    pub oc_writebacks: u64,
    pub sq_flushes: u64,
    /// Operand accesses to P2 (or with the cache off) and to P4, loads and stores.
    pub uncached: [u64; 2],
    pub p4: [u64; 2],
    /// Stores that went to memory through a write-through area.
    pub write_through: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
enum Area {
    /// P0/U0, P1 or P3 with the write policy `CCR` gives it.
    Cached {
        write_through: bool,
    },
    /// P2 (and any access while the cache is off).
    Uncached,
    P4,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct CacheBus<M: PhysMem> {
    pub mem: M,
    ccr: u32,
    /// Address translation is on (`MMUCR.AT`, [`CacheBus::mmu`]).
    at: bool,
    /// The page of the translated access being made ([`CacheBus::translated`]): its
    /// physical address and the address bits kept within it, and whether it goes through
    /// the cache and writes through. Outside such an access: no base, all 29 bits kept,
    /// and what CCR says.
    x_base: u32,
    x_mask: u32,
    x_on: bool,
    x_c: bool,
    x_wt: bool,
    /// The mode the CPU last asked the MMU in ([`Bus::mmu_check`]): the access that
    /// follows is found in the TLB the same way.
    x_md: bool,
    /// The memory management unit's registers and TLBs.
    pub mmu: Mmu,
    #[serde(with = "crate::state::boxed_arr")]
    pub ic: Box<[Line; IC_LINES]>,
    #[serde(with = "crate::state::boxed_arr")]
    pub oc: Box<[Line; OC_LINES]>,
    pub stats: Stats,
    /// Store Queues SQ0 and SQ1 (32 bytes each, `0xE000_0000-0xE3FF_FFFF`).
    pub sq: [[u8; LINE]; 2],
    /// `QACR0`/`QACR1`: bits 4:2 become external address bits 28:26 on a flush.
    qacr: [u32; 2],
    /// What the accesses cost ([`Bus::set_time`], [`Bus::take_hold`]).
    pub bsc: Bsc,
    /// When set, every load from outside system RAM (devices, on-chip registers, ROM) or
    /// through P2 (RAM as it is, not as the cache has it), with the value it returned,
    /// in order: what a replay of the program needs.
    pub io_log: Option<Vec<(u32, u32)>>,
    /// Counts every change to the instruction cache (a fill, ICI, a write to its arrays,
    /// any CCR write): a translator that decoded from it need look again only when this
    /// has moved. Code that changes `ic` itself must note it too ([`CacheBus::ic_note`]).
    /// `ic_epoch` is the count at the last change to all lines at once (ICI, or a CCR
    /// write, which can turn the cache off or change how it is indexed) or to how their
    /// contents are numbered.
    pub ic_gen: u64,
    pub ic_epoch: u64,
    /// What each instruction-cache line holds, as two numbers a translator can compare
    /// with ones it kept: its contents' number (the same for the same tag and data
    /// whenever they come back, while `ic_epoch` stands; 0: not valid), and whose line
    /// it is: its tag under [`IDENT`] ([`CacheBus::key_of`]), or 0 if it is not valid.
    #[serde(with = "crate::state::boxed_arr")]
    pub ic_ident: Box<[[u32; 2]; IC_LINES]>,
    ic_ids: IcIds,
}

/// Ask the host for the line of its memory at `p`, ahead of a use that would otherwise
/// wait for it (nothing where the host has no way to ask).
#[inline(always)]
pub fn prefetch<T>(p: *const T) {
    // SAFETY: a prefetch reads nothing: any address is one to ask for.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::x86_64::_mm_prefetch::<{ core::arch::x86_64::_MM_HINT_T0 }>(p as *const i8)
    };
    #[cfg(not(target_arch = "x86_64"))]
    let _ = p;
}

/// The numbers of the contents instruction-cache lines have held ([`CacheBus::ic_ident`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct IcIds {
    /// What each line of system RAM last held in the instruction cache, looked at first
    /// for a line from there.
    ram: Held,
    /// Each line's last few contents, looked through first for a line from anywhere
    /// else, and the place each line's next one takes.
    #[serde(with = "crate::state::boxed_arr")]
    recent: Box<[Recent; IC_LINES]>,
    #[serde(with = "crate::state::arr")]
    at: [u8; IC_LINES],
    #[serde(with = "crate::state::sorted_map")]
    all: std::collections::HashMap<(u32, [u8; LINE]), u32, std::hash::BuildHasherDefault<Fold>>,
    next: u32,
}

/// The last contents of one instruction-cache line: their tags and numbers (0: none yet)
/// side by side in one line of the host's cache, so that a look reads the data only of a
/// tag that matches, which is within one line of it too.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
#[repr(C, align(64))]
struct Recent {
    #[serde(with = "crate::state::arr")]
    tag: [u32; RECENT],
    #[serde(with = "crate::state::arr")]
    id: [u32; RECENT],
    #[serde(with = "crate::state::arr")]
    data: [[u8; LINE]; RECENT],
}

const _: () = assert!(RECENT == 8 && LINE == 32 && std::mem::size_of::<Recent>() == 320);

/// What one line of system RAM held when it last went into the instruction cache: the
/// tag it had there, its contents and their number (0: none yet), in one line of the
/// host's cache. Where it is follows from the fetch's address alone, so the host can be
/// asked for it before the fill has read anything ([`CacheBus::ic_prefetch`]); the table
/// of all contents is found only by the contents, two more of the host's misses after
/// the line's own, each waiting for the one before.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
#[repr(C, align(64))]
struct HeldLine {
    tag: u32,
    id: u32,
    #[serde(with = "crate::state::arr")]
    data: [u8; LINE],
}

/// [`HeldLine`]s by the line's place in system RAM, made when the first is asked for
/// (memory the host hands out only as it is written). A copy starts with none: they only
/// say again what [`IcIds::all`] says.
#[derive(serde::Serialize, serde::Deserialize)]
struct Held(Option<Box<[HeldLine]>>);

/// System RAM's lines (16 MB of them).
const RAM_LINES: usize = (1 << 24) / LINE;

impl Clone for Held {
    fn clone(&self) -> Self {
        Held(None)
    }
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Held(..)" } else { "Held(none)" })
    }
}

impl Held {
    /// Where the line with `tag` in instruction-cache line `i` is among RAM's, if it is
    /// of RAM (physical 0x0C00_0000 to 0x0FFF_FFFF, the 16 MB four times): the tag is the
    /// address from bit 10 up, and bits 9:5 are the same in every way of indexing.
    #[inline(always)]
    fn place(i: usize, tag: u32) -> Option<usize> {
        (tag >> 16 == 3).then_some(((tag as usize & 0x3FFF) << 5) | (i & 31))
    }

    fn lines(&mut self) -> &mut [HeldLine] {
        self.0.get_or_insert_with(|| {
            let layout = std::alloc::Layout::array::<HeldLine>(RAM_LINES).unwrap();
            // SAFETY: all zeroes is a `HeldLine` (no number yet); the memory is the
            // box's from here, of the layout a boxed slice of that length frees.
            unsafe {
                let p = std::alloc::alloc_zeroed(layout) as *mut HeldLine;
                if p.is_null() {
                    std::alloc::handle_alloc_error(layout);
                }
                Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, RAM_LINES))
            }
        })
    }
}

const RECENT: usize = 8;

/// The hash of [`IcIds::all`]'s keys: a multiply and a fold a word (the standard one costs
/// more than the rest of a fill's note).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Default)]
struct Fold(u64);

impl Fold {
    #[inline(always)]
    fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x517C_C1B7_2722_0A95);
    }
}

impl std::hash::Hasher for Fold {
    fn finish(&self) -> u64 {
        // (The table takes its place from the low bits, which the multiply leaves poor.)
        self.0 ^ self.0 >> 32
    }
    fn write(&mut self, b: &[u8]) {
        let mut words = b.chunks_exact(8);
        for w in &mut words {
            self.add(u64::from_le_bytes(w.try_into().unwrap()));
        }
        for &x in words.remainder() {
            self.add(x as u64);
        }
    }
    fn write_u32(&mut self, v: u32) {
        self.add(v as u64);
    }
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
}

impl IcIds {
    /// More than a game's code makes; past it the numbering starts over.
    const MOST: usize = 1 << 20;

    fn new() -> Self {
        let none = Recent { tag: [0; RECENT], id: [0; RECENT], data: [[0; LINE]; RECENT] };
        Self { ram: Held(None), recent: vec![none; IC_LINES].try_into().unwrap(), at: [0; IC_LINES], all: Default::default(), next: 1 }
    }

    /// The number of `tag` and `data` among all contents, a new one if they are new;
    /// `None` when no number is left for new ones.
    fn number(&mut self, tag: u32, data: &[u8; LINE]) -> Option<u32> {
        match self.all.get(&(tag, *data)) {
            Some(&id) => Some(id),
            None => {
                if self.all.len() == Self::MOST {
                    return None;
                }
                self.next += 1;
                self.all.insert((tag, *data), self.next - 1);
                Some(self.next - 1)
            }
        }
    }

    /// Ask the host for what [`IcIds::id`] looks at first for line `i` with `tag`.
    #[inline]
    fn prefetch(&self, i: usize, tag: u32) {
        match (Held::place(i, tag), &self.ram.0) {
            (Some(at), Some(lines)) => prefetch(&lines[at]),
            (Some(_), None) => {}
            (None, _) => prefetch(&self.recent[i]),
        }
    }

    /// The number of line `i`'s contents; `None` when no number is left for new ones.
    fn id(&mut self, i: usize, tag: u32, data: &[u8; LINE]) -> Option<u32> {
        if let Some(at) = Held::place(i, tag) {
            let h = &self.ram.lines()[at];
            if h.id != 0 && h.tag == tag && h.data == *data {
                return Some(h.id);
            }
            let id = self.number(tag, data)?;
            self.ram.lines()[at] = HeldLine { tag, id, data: *data };
            return Some(id);
        }
        let r = &mut self.recent[i];
        for k in 0..RECENT {
            if r.tag[k] == tag && r.id[k] != 0 && r.data[k] == *data {
                return Some(r.id[k]);
            }
        }
        let id = self.number(tag, data)?;
        let r = &mut self.recent[i];
        let k = self.at[i] as usize % RECENT;
        (r.tag[k], r.id[k], r.data[k]) = (tag, id, *data);
        self.at[i] = self.at[i].wrapping_add(1);
        Some(id)
    }
}

impl<M: PhysMem> CacheBus<M> {
    /// Power-on state: both caches off and empty (the real contents are
    /// undefined until software clears them; empty is the useful choice).
    pub fn new(mem: M) -> Self {
        Self {
            mem,
            ccr: 0,
            at: false,
            x_base: 0,
            x_mask: 0x1FFF_FFFF,
            x_on: false,
            x_c: true,
            x_wt: false,
            x_md: true,
            mmu: Mmu::new(),
            ic: vec![Line::default(); IC_LINES].try_into().unwrap(),
            oc: vec![Line::default(); OC_LINES].try_into().unwrap(),
            stats: Stats::default(),
            sq: [[0; LINE]; 2],
            qacr: [0; 2],
            bsc: Bsc::new(),
            io_log: None,
            ic_gen: 1,
            ic_epoch: 1,
            ic_ident: vec![[0; 2]; IC_LINES].try_into().unwrap(),
            ic_ids: IcIds::new(),
        }
    }

    /// Instruction-cache line `i` has changed: count it, and say what it holds now.
    pub fn ic_note(&mut self, i: usize) {
        self.ic_gen += 1;
        let l = self.ic[i];
        if !l.valid {
            self.ic_ident[i] = [0, 0];
        } else if let Some(id) = self.ic_ids.id(i, l.tag, &l.data) {
            self.ic_ident[i] = [id, IDENT | l.tag];
        } else {
            // No number left: all contents are numbered afresh, which is a change to all
            // lines for whoever kept numbers.
            self.ic_ids = IcIds::new();
            self.ic_note_all();
        }
    }

    /// All instruction-cache lines have changed, or what is asked of them has.
    fn ic_note_all(&mut self) {
        for i in 0..IC_LINES {
            self.ic_note(i);
        }
        self.ic_gen += 1;
        self.ic_epoch = self.ic_gen;
    }

    pub fn ccr(&self) -> u32 {
        self.ccr & ccr::READ_MASK
    }

    /// Write `CCR`: `OCI` and `ICI` act immediately and are not stored.
    pub fn set_ccr(&mut self, v: u32) {
        let v = v & ccr::MASK;
        if v & ccr::OCI != 0 {
            for l in self.oc.iter_mut() {
                l.valid = false;
                l.dirty = false;
                l.rekey();
            }
        }
        if v & ccr::ICI != 0 {
            for l in self.ic.iter_mut() {
                l.valid = false;
                l.rekey();
            }
        }
        // Any write: ICE and IIX change what a fetch finds as much as ICI does.
        self.ic_note_all();
        self.ccr = v & ccr::READ_MASK;
    }

    /// Write every dirty operand line back and clear its U bit, as software
    /// would with `OCBWB` over the whole cache.
    pub fn write_back_all(&mut self) {
        for i in 0..OC_LINES {
            self.write_back(i);
        }
    }

    // ----- address decoding -------------------------------------------------

    /// Make an access to the translated page `p`: within `f`, physical addresses and
    /// tags are the page's, the cache's indices still the address's own.
    #[inline(always)]
    fn translated<R>(&mut self, p: Page, f: impl FnOnce(&mut Self) -> R) -> R {
        (self.x_base, self.x_mask, self.x_c, self.x_wt, self.x_on) = (p.base, p.mask, p.c, p.wt, true);
        let r = f(self);
        (self.x_base, self.x_mask, self.x_c, self.x_wt, self.x_on) = (0, 0x1FFF_FFFF, true, false, false);
        r
    }

    /// A load from an address in a translated area, with translation on. (An address
    /// with no page, which the CPU's question would have refused, is read as it stands.)
    #[cold]
    #[inline(never)]
    fn x_load(&mut self, a: u32, n: usize, second: bool) -> (u32, u32) {
        let f = |s: &mut Self| {
            let lo = s.load(a, n);
            (lo, if second { s.second(a.wrapping_add(4)) } else { 0 })
        };
        match self.mmu.data_page(a, self.x_md) {
            Some(p) => self.translated(p, f),
            None => f(self),
        }
    }

    #[cold]
    #[inline(never)]
    fn x_store(&mut self, a: u32, n: usize, v: u32, second: Option<u32>) {
        let f = |s: &mut Self| {
            s.store(a, n, v);
            if let Some(hi) = second {
                s.set_second(a.wrapping_add(4), hi);
            }
        };
        match self.mmu.data_page(a, self.x_md) {
            Some(p) => self.translated(p, f),
            None => f(self),
        }
    }

    #[cold]
    #[inline(never)]
    fn x_fetch(&mut self, a: u32) -> u16 {
        match self.mmu.fetch_page(a, self.x_md) {
            Some(p) => self.translated(p, |s| s.fetch_slow(a)),
            None => self.fetch_slow(a),
        }
    }

    fn area(&self, a: u32) -> Area {
        if self.x_on {
            // A translated page says for itself whether it is cached and how written.
            return if self.ccr & ccr::OCE == 0 || !self.x_c { Area::Uncached } else { Area::Cached { write_through: self.x_wt } };
        }
        let region = a >> 29;
        let cached = |wt: bool| {
            if self.ccr & ccr::OCE == 0 {
                Area::Uncached
            } else {
                Area::Cached { write_through: wt }
            }
        };
        match region {
            0..=3 => cached(self.ccr & ccr::WT != 0),
            4 => cached(self.ccr & ccr::CB == 0),
            5 => Area::Uncached,
            6 => cached(self.ccr & ccr::WT != 0),
            _ => Area::P4,
        }
    }

    /// The address's bits below the area's: what a cache's index is taken from (the
    /// address as the program has it, translated or not).
    fn low(a: u32) -> u32 {
        a & 0x1FFF_FFFF
    }

    /// The physical address of `a`: its low 29 bits, or within a translated access
    /// ([`CacheBus::translated`]) the page's address with `a`'s bits inside the page.
    #[inline(always)]
    fn phys(&self, a: u32) -> u32 {
        self.x_base | (a & self.x_mask)
    }

    /// The tag a cache line holding `a` has: physical address bits 28:10.
    #[inline(always)]
    fn tag_of(&self, a: u32) -> u32 {
        (self.phys(a) >> 10) & 0x7_FFFF
    }

    /// [`CacheBus::tag_of`] for an address that is not translated.
    fn tag_bits(a: u32) -> u32 {
        (a >> 10) & 0x7_FFFF
    }

    /// P0/U0, P1 and P3 go through the caches (a translated page only if it says so);
    /// P2 and P4 do not.
    #[inline(always)]
    fn cacheable(&self, a: u32) -> bool {
        cacheable(a) && self.x_c
    }

    /// Operand cache entry for a normal access, or `None` when `ORA` makes
    /// the access RAM (then the returned index is into the RAM half).
    fn oc_index(&self, a: u32) -> OcSlot {
        let p = Self::low(a);
        let low = ((p >> 5) & 0xFF) as usize;
        if self.ccr & ccr::ORA != 0 {
            // Half the array is cache (top index bit 0), half is RAM (top bit 1).
            if (p >> 26) & 7 == 7 {
                OcSlot::Ram(256 + low)
            } else {
                OcSlot::Cache(low)
            }
        } else {
            let top = if self.ccr & ccr::OIX != 0 {
                (p >> 25) & 1
            } else {
                (p >> 13) & 1
            };
            OcSlot::Cache(top as usize * 256 + low)
        }
    }

    fn ic_index(&self, a: u32) -> usize {
        let p = Self::low(a);
        if self.ccr & ccr::IIX != 0 {
            (((p >> 25) & 1) as usize) << 7 | ((p >> 5) & 0x7F) as usize
        } else {
            ((p >> 5) & 0xFF) as usize
        }
    }

    // ----- operand cache core -----------------------------------------------

    /// The physical address of the line in operand-cache entry `i`: its tag plus the
    /// offset within the 1 KB the tag does not cover. That offset is address bits 9:5,
    /// which are the low five index bits in every index mode.
    fn line_addr(&self, i: usize) -> u32 {
        (self.oc[i].tag << 10) | ((i as u32 & 0x1F) << 5)
    }

    /// The address of entry `i`'s line if it is valid and dirty: what replacing it
    /// writes back.
    fn dirty_victim(&self, i: usize) -> Option<u32> {
        (self.oc[i].valid && self.oc[i].dirty).then(|| self.line_addr(i))
    }

    /// Write line `i` back to memory if valid and dirty, clearing U.
    fn write_back(&mut self, i: usize) {
        let l = self.oc[i];
        if l.valid && l.dirty {
            let a = self.line_addr(i);
            self.mem.write_line(a, &l.data);
            self.oc[i].dirty = false;
            self.stats.oc_writebacks += 1;
        }
    }

    /// Replace line `i` with the line holding `a`, writing the victim back
    /// first. With `why` `None` it allocates without reading memory (`MOVCA.L`).
    fn oc_allocate(&mut self, i: usize, a: u32, why: Option<Miss>) {
        // The fill reads memory before the victim is written back (measured on the console:
        // reading a mirror of a dirty line's address returns the old memory contents).
        let base = self.phys(a) & !(LINE as u32 - 1);
        let victim = self.dirty_victim(i);
        let data = match why {
            Some(why) => {
                self.stats.oc_fills += 1;
                self.bsc.fill(why, base, (a >> 2) & 7, victim);
                self.mem.read_line(base)
            }
            None => {
                // MOVCA.L: two cycles, and its victim's write-back behind them.
                match victim {
                    Some(v) => self.bsc.write_back(v, 2),
                    None => self.bsc.internal(2),
                }
                self.oc[i].data
            }
        };
        self.write_back(i);
        self.oc[i] = Line {
            key: self.tag_of(a),
            tag: self.tag_of(a),
            valid: true,
            dirty: false,
            data,
        };
    }

    /// For generated code, with the cache as [`Self::load`]'s plain case has it (on, no RAM
    /// mode, copy-back in P1) and `a` in P1: whether a miss of line `i` by `a` stays within
    /// system RAM, the line read and a dirty victim's write-back both.
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))] // (Until the AArch64 backend inlines loads and stores.)
    pub(in crate::sh4) fn ram_miss(&self, i: usize, a: u32) -> bool {
        let ram = |p: u32| p & 0x1C00_0000 == 0x0C00_0000;
        ram(self.phys(a)) && self.dirty_victim(i).is_none_or(ram)
    }

    /// The miss itself, as [`Self::load`] and [`Self::store`] take it up to the data's
    /// move: counted, the line filled.
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))] // (Until the AArch64 backend inlines loads and stores.)
    pub(in crate::sh4) fn miss_fill(&mut self, i: usize, a: u32, store: bool) {
        if store {
            self.stats.oc_store_misses += 1;
            self.oc_allocate(i, a, Some(Miss::Store));
        } else {
            self.stats.oc_load_misses += 1;
            self.oc_allocate(i, a, Some(Miss::Load));
        }
    }

    fn oc_hit(&self, i: usize, a: u32) -> bool {
        let l = &self.oc[i];
        l.valid && l.tag == self.tag_of(a)
    }

    /// The operand-cache line holding `a`, when the access is a plain hit: the cache on
    /// without RAM mode, a cacheable area, the line present. The usual case, kept small
    /// enough to inline into the interpreter; [`Self::load`] and [`Self::store`] do the
    /// same and everything else.
    #[inline(always)]
    fn oc_fast(&mut self, a: u32) -> Option<&mut Line> {
        if self.ccr & (ccr::OCE | ccr::ORA) != ccr::OCE || !self.cacheable(a) || !self.bsc.settled() {
            return None;
        }
        // (Never within a translated access: those are turned aside before this.)
        debug_assert!(!self.x_on);
        let p = Self::low(a);
        let top = if self.ccr & ccr::OIX != 0 { (p >> 25) & 1 } else { (p >> 13) & 1 };
        let l = &mut self.oc[(top as usize * 256 + ((p >> 5) & 0xFF) as usize) % OC_LINES];
        (l.valid && l.tag == Self::tag_bits(a)).then_some(l)
    }

    /// Whether a store to `a` goes to memory as well as the cache (when the cache is on).
    #[inline(always)]
    fn write_through(&self, a: u32) -> bool {
        if a >> 29 == 4 { self.ccr & ccr::CB == 0 } else { self.ccr & ccr::WT != 0 }
    }

    #[inline(always)]
    fn load_fast<const N: usize>(&mut self, a: u32) -> Option<[u8; N]> {
        let l = self.oc_fast(a)?;
        let off = (a as usize) & (LINE - 1);
        let d = l.data.get(off..off + N)?.try_into().unwrap();
        self.stats.oc_hits += 1;
        Some(d)
    }

    /// A store that hits a copy-back line: into the line, which becomes dirty.
    #[inline(always)]
    fn store_fast<const N: usize>(&mut self, a: u32, v: [u8; N]) -> bool {
        if self.write_through(a) {
            return false;
        }
        let Some(l) = self.oc_fast(a) else { return false };
        let off = (a as usize) & (LINE - 1);
        let Some(d) = l.data.get_mut(off..off + N) else { return false };
        d.copy_from_slice(&v);
        l.dirty = true;
        self.stats.oc_hits += 1;
        self.stats.oc_store_hits += 1;
        true
    }

    // ----- loads and stores -------------------------------------------------

    fn mem_read(&mut self, a: u32, n: usize) -> u32 {
        match n {
            1 => self.mem.read8(a) as u32,
            2 => self.mem.read16(a) as u32,
            _ => self.mem.read32(a),
        }
    }

    /// A write that goes to the bus (uncached, or written through).
    fn bus_write(&mut self, p: u32, n: usize, v: u32) {
        // (RAM is never a device that holds an access. A program in write-through mode, as
        // dcload is, makes all its stores here.)
        if p & 0x1C00_0000 == 0x0C00_0000 {
            let s = self.bsc.write_from(p, n, self.bsc.access_at());
            self.mem.bus_start(s);
            if !self.mem.ram_store(p, n, v) {
                self.mem_write(p, n, v);
            }
            self.dma_sync();
            return;
        }
        let ready = self.mem.bus_ready(p, n, true, self.bsc.access_at());
        let s = self.bsc.write_from(p, n, ready);
        self.mem.bus_start(s);
        self.mem_write(p, n, v);
        self.dma_sync();
    }

    /// Give the bus a DMA transfer the last write began, and the DMA what the CPU's
    /// accesses put it back by.
    #[inline(always)]
    fn dma_sync(&mut self) {
        if let Some((w, turn)) = self.mem.take_dma() {
            self.bsc.dma_begin(w, turn);
        }
        if self.bsc.dma_shift != 0 {
            self.mem.dma_delay(std::mem::take(&mut self.bsc.dma_shift));
        }
    }

    fn mem_write(&mut self, a: u32, n: usize, v: u32) {
        match n {
            1 => self.mem.write8(a, v as u8),
            2 => self.mem.write16(a, v as u16),
            _ => self.mem.write32(a, v),
        }
    }

    #[inline(never)]
    fn load(&mut self, a: u32, n: usize) -> u32 {
        let v = self.load_inner(a, n);
        let p = self.phys(a);
        if let Some(log) = &mut self.io_log
            && (p & 0x1C00_0000 != 0x0C00_0000 || a >> 29 == 5)
        {
            log.push((a, v));
        }
        v
    }

    fn load_inner(&mut self, a: u32, n: usize) -> u32 {
        match self.area(a) {
            Area::P4 => {
                self.stats.p4[0] += 1;
                self.p4_load(a, n)
            }
            Area::Uncached => {
                self.stats.uncached[0] += 1;
                let p = self.phys(a);
                let ready = self.mem.bus_ready(p, n, false, self.bsc.access_at());
                let s = self.bsc.read_from(Side::Operand, p, n, ready);
                self.mem.bus_start(s);
                let v = self.mem_read(p, n);
                let held = self.mem.read_held();
                if held != 0 {
                    self.bsc.read_held(Side::Operand, held);
                }
                v
            }
            Area::Cached { .. } => {
                let off = (a as usize) & (LINE - 1);
                match self.oc_index(a) {
                    OcSlot::Ram(i) => le(&self.oc[i].data, off, n),
                    OcSlot::Cache(i) => {
                        if self.oc_hit(i, a) {
                            self.stats.oc_hits += 1;
                            self.bsc.hit(self.phys(a) & !(LINE as u32 - 1), (a >> 2) & 7, false);
                        } else {
                            self.stats.oc_load_misses += 1;
                            self.oc_allocate(i, a, Some(Miss::Load));
                        }
                        le(&self.oc[i].data, off, n)
                    }
                }
            }
        }
    }

    #[inline(never)]
    fn store(&mut self, a: u32, n: usize, v: u32) {
        match self.area(a) {
            Area::P4 => {
                self.stats.p4[1] += 1;
                self.p4_store(a, n, v)
            }
            Area::Uncached => {
                self.stats.uncached[1] += 1;
                let p = self.phys(a);
                // (A store that goes to no cache line waits for a fill like any other.)
                self.bsc.store_wait();
                self.bus_write(p, n, v)
            }
            Area::Cached { write_through } => {
                let off = (a as usize) & (LINE - 1);
                match self.oc_index(a) {
                    OcSlot::Ram(i) => put_le(&mut self.oc[i].data, off, n, v),
                    OcSlot::Cache(i) => {
                        if self.oc_hit(i, a) {
                            self.stats.oc_hits += 1;
                            self.stats.oc_store_hits += 1;
                            self.bsc.hit(self.phys(a) & !(LINE as u32 - 1), (a >> 2) & 7, true);
                        } else if write_through {
                            // Write-through misses do not allocate.
                            self.stats.oc_store_misses += 1;
                            self.stats.write_through += 1;
                            let p = self.phys(a);
                            self.bus_write(p, n, v);
                            return;
                        } else {
                            self.stats.oc_store_misses += 1;
                            self.oc_allocate(i, a, Some(Miss::Store));
                        }
                        put_le(&mut self.oc[i].data, off, n, v);
                        if write_through {
                            self.stats.write_through += 1;
                            let p = self.phys(a);
                            self.bus_write(p, n, v);
                        } else {
                            self.oc[i].dirty = true;
                        }
                    }
                }
            }
        }
    }

    /// The upper word of a 64-bit access whose lower word [`Self::load`] has just read:
    /// no second access is counted or timed.
    #[inline(never)]
    fn second(&mut self, a: u32) -> u32 {
        if let Area::Cached { .. } = self.area(a) {
            let (OcSlot::Cache(i) | OcSlot::Ram(i)) = self.oc_index(a);
            return le(&self.oc[i].data, (a as usize) & (LINE - 1), 4);
        }
        let (stats, bsc) = (self.stats, self.bsc.clone());
        let v = self.load(a, 4);
        (self.stats, self.bsc) = (stats, bsc);
        v
    }

    /// The same for a store.
    #[inline(never)]
    fn set_second(&mut self, a: u32, v: u32) {
        let (stats, bsc) = (self.stats, self.bsc.clone());
        self.store(a, 4, v);
        (self.stats, self.bsc) = (stats, bsc);
    }

    /// The word at `a` as a load would find it (what the operand cache holds if it has
    /// the line, memory otherwise), with nothing filled, counted or timed.
    pub fn peek32(&mut self, a: u32) -> u32 {
        if let Area::P4 = self.area(a) {
            return 0;
        }
        if self.ccr & ccr::OCE != 0
            && self.cacheable(a)
            && let OcSlot::Cache(i) = self.oc_index(a)
        {
            let l = &self.oc[i];
            if l.valid && l.tag == self.tag_of(a) {
                let off = (a as usize) & (LINE - 1) & !3;
                return u32::from_le_bytes(l.data[off..off + 4].try_into().unwrap());
            }
        }
        self.mem.read32(self.phys(a))
    }

    /// The instruction-cache line a fetch from `a` would hit, if it would (the cache on,
    /// `a` cacheable, the line there): what a translator decodes from. Nothing is counted.
    #[inline]
    pub fn ic_line(&self, a: u32) -> Option<&[u8; LINE]> {
        if self.ccr & ccr::ICE == 0 || !self.cacheable(a) {
            return None;
        }
        let l = &self.ic[self.ic_index(a) % IC_LINES];
        (l.valid && l.tag == self.tag_of(a)).then_some(&l.data)
    }

    /// A fetch from `a` may be about to fill its line: ask the host now for what the
    /// fill reads (the cache's line, the memory's, what the line last held: each is a
    /// miss of the host's that the others need not wait for). Nothing is read or counted.
    #[inline]
    pub fn ic_prefetch(&self, a: u32) {
        let i = self.ic_index(a) % IC_LINES;
        prefetch(&self.ic[i]);
        self.ic_ids.prefetch(i, self.tag_of(a));
        self.mem.prefetch_line(self.phys(a) & !(LINE as u32 - 1));
    }

    /// Whether a fetch from `a` would fill its line: the cache on, `a` cacheable, the line
    /// not there.
    pub fn ic_missing(&self, a: u32) -> bool {
        self.ccr & ccr::ICE != 0 && self.cacheable(a) && self.ic_line(a).is_none()
    }

    /// The instruction-cache line a fetch from `a` uses in the present mode (for
    /// [`CacheBus::ic_ident`]).
    #[inline]
    pub fn ic_slot(&self, a: u32) -> usize {
        self.ic_index(a) % IC_LINES
    }

    /// `n` instruction fetches that hit, as [`Bus::fetch`] counts them (for a translator
    /// that ran them from what [`CacheBus::ic_line`] gave).
    #[inline]
    pub fn ic_hits(&mut self, n: u64) {
        if n > 0 {
            self.stats.ic_hits += n;
            self.bsc.fetch_cached();
        }
    }

    /// Whether [`Bus::fetch_ahead`] of the line at `a` would do nothing (no fill).
    pub fn ahead_hits(&self, a: u32) -> bool {
        let Some(i) = self.ahead_slot(a) else { return true };
        let l = &self.ic[i];
        l.valid && l.tag == self.tag_of(a)
    }

    /// What [`CacheBus::ic_ident`] has, beside its contents' number, for a valid line
    /// that holds `a`.
    pub fn key_of(a: u32) -> u32 {
        IDENT | Self::tag_bits(a)
    }

    /// The instruction-cache line [`CacheBus::ahead_hits`] looks at for `a`; `None` where
    /// it says yes without looking.
    pub fn ahead_slot(&self, a: u32) -> Option<usize> {
        if self.ccr & ccr::ICE == 0 || !self.cacheable(a) {
            return None;
        }
        let p = self.phys(a);
        if !(matches!(p >> 24, 0x0C..=0x0F) || p < 0x0020_0000) {
            return None;
        }
        Some(self.ic_index(a) % IC_LINES)
    }

    #[inline(never)]
    /// The instruction at `a` as a fetch would find it (what the instruction cache holds
    /// if it has the line, memory otherwise), with nothing filled, counted or timed: for
    /// looking at the next instruction without fetching it.
    pub fn peek_fetch(&mut self, a: u32) -> u16 {
        if self.ccr & ccr::ICE != 0 && self.cacheable(a) {
            let l = &self.ic[self.ic_index(a) % IC_LINES];
            if l.valid && l.tag == self.tag_of(a) {
                let off = (a as usize) & (LINE - 1) & !1;
                return u16::from_le_bytes([l.data[off], l.data[off + 1]]);
            }
        }
        match self.area(a) {
            Area::P4 => 0,
            _ => self.mem.read16(self.phys(a)),
        }
    }

    fn fetch_slow(&mut self, a: u32) -> u16 {
        if self.ccr & ccr::ICE == 0 || !self.cacheable(a) {
            return match self.area(a) {
                Area::P4 => self.p4_load(a, 2) as u16,
                _ => {
                    let p = self.phys(a);
                    self.bsc.fetch_uncached(p);
                    self.mem.read16(p)
                }
            };
        }
        let i = self.ic_index(a);
        let tag = self.tag_of(a);
        self.bsc.fetch_cached();
        if self.ic[i].valid && self.ic[i].tag == tag {
            self.stats.ic_hits += 1;
        } else {
            let base = self.phys(a) & !(LINE as u32 - 1);
            // The fill reads memory, not the operand cache: dirty data is
            // invisible to instruction fetch until written back.
            self.bsc.fetch_fill(base, true);
            let data = self.mem.read_line(base);
            self.stats.ic_fills += 1;
            self.ic[i] = Line {
                key: tag,
                tag,
                valid: true,
                dirty: false,
                data,
            };
            self.ic_note(i);
        }
        le(&self.ic[i].data, (a as usize) & (LINE - 1), 2) as u16
    }

    // ----- P4: cache arrays and CCR -----------------------------------------

    fn p4_load(&mut self, a: u32, n: usize) -> u32 {
        if a == ccr::ADDR {
            self.bsc.onchip(a, n, false);
            return self.ccr();
        }
        match a {
            sq::QACR0 | sq::QACR1 => {
                self.bsc.onchip(a, n, false);
                return self.qacr[((a - sq::QACR0) / 4) as usize];
            }
            _ => {}
        }
        if let Some(r) = self.mmu.read_reg(a & !3) {
            self.bsc.onchip(a, n, false);
            let v = r >> (8 * (a & 3));
            return if n == 4 { v } else { v & ((1 << (8 * n)) - 1) };
        }
        if Mmu::is_array(a) {
            self.bsc.array();
            return self.mmu.read_array(a);
        }
        if sq::contains(a) {
            // The store queues cannot be read back: the console returns 0 for words
            // just written, in privileged and user mode (exc_suite sc_sq_readback,
            // sc_user_read_sq, 2026-11-29).
            return 0;
        }
        if matches!(a >> 24, 0xF0 | 0xF1 | 0xF4 | 0xF5) {
            self.bsc.array();
        }
        match a >> 24 {
            0xF0 => {
                let l = &self.ic[((a >> 5) & 0xFF) as usize];
                (l.tag << 10) | l.valid as u32
            }
            0xF1 => {
                let l = &self.ic[((a >> 5) & 0xFF) as usize];
                le(&l.data, (a as usize) & (LINE - 1), n)
            }
            0xF4 => {
                let l = &self.oc[((a >> 5) & 0x1FF) as usize];
                (l.tag << 10) | (l.dirty as u32) << 1 | l.valid as u32
            }
            0xF5 => {
                let l = &self.oc[((a >> 5) & 0x1FF) as usize];
                le(&l.data, (a as usize) & (LINE - 1), n)
            }
            _ => {
                // The register is read when the access gets to it, not when the
                // instruction issued.
                let at = self.bsc.onchip(a, n, false);
                self.mem.advance(at);
                self.mem_read(a, n)
            }
        }
    }

    fn p4_store(&mut self, a: u32, n: usize, v: u32) {
        if a == ccr::ADDR {
            self.bsc.onchip(a, n, true);
            self.set_ccr(v);
            return;
        }
        match a {
            sq::QACR0 | sq::QACR1 => {
                self.bsc.onchip(a, n, true);
                return self.qacr[((a - sq::QACR0) / 4) as usize] = v & sq::QACR_MASK;
            }
            _ => {}
        }
        let sh = 8 * (a & 3);
        if self.mmu.write_reg(a & !3, v << sh, if n == 4 { u32::MAX } else { ((1u32 << (8 * n)) - 1) << sh }) {
            self.bsc.onchip(a, n, true);
            let at = self.mmu.on();
            if at != self.at {
                self.at = at;
                // What translation is on or off for is asked of the lines anew by
                // whoever kept an answer (the fast core's generated code takes
                // addresses in P0 by it: `fast::Hits`): told as a change to all lines.
                self.ic_note_all();
            }
            return;
        }
        if Mmu::is_array(a) {
            self.bsc.array();
            // (An associative write that finds two entries is a multiple hit: not raised.)
            let _ = self.mmu.write_array(a, v);
            return;
        }
        if sq::contains(a) {
            if self.at {
                // (A store to a queue's address looks in the UTLB too: URC steps.)
                self.mmu.count();
            }
            self.bsc.sq_store((a as usize >> 5) & 1);
            put_le(
                &mut self.sq[(a as usize >> 5) & 1],
                (a as usize) & (LINE - 1),
                n,
                v,
            );
            return;
        }
        if matches!(a >> 24, 0xF0 | 0xF1 | 0xF4 | 0xF5) {
            self.bsc.array();
        }
        match a >> 24 {
            0xF0 => {
                let i = ((a >> 5) & 0xFF) as usize;
                let tag = (v >> 10) & 0x7_FFFF;
                if a & 8 != 0 {
                    // Associative: only a line already holding this tag changes.
                    if self.ic[i].valid && self.ic[i].tag == tag {
                        self.ic[i].valid = v & 1 != 0;
                    }
                } else {
                    self.ic[i].tag = tag;
                    self.ic[i].valid = v & 1 != 0;
                }
                self.ic[i].rekey();
                self.ic_note(i);
            }
            0xF1 => {
                let i = ((a >> 5) & 0xFF) as usize;
                put_le(&mut self.ic[i].data, (a as usize) & (LINE - 1), n, v);
                self.ic_note(i);
            }
            0xF4 => {
                let i = ((a >> 5) & 0x1FF) as usize;
                let tag = (v >> 10) & 0x7_FFFF;
                let (u, vv) = (v & 2 != 0, v & 1 != 0);
                if a & 8 != 0 {
                    if self.oc[i].valid && self.oc[i].tag == tag {
                        // A hit that clears U flushes the dirty line first (measured).
                        if !u {
                            self.write_back(i);
                        }
                        self.oc[i].dirty = u;
                        self.oc[i].valid = vv;
                    }
                } else {
                    // Replacing a valid dirty entry writes it back first.
                    self.write_back(i);
                    self.oc[i].tag = tag;
                    self.oc[i].dirty = u;
                    self.oc[i].valid = vv;
                }
                self.oc[i].rekey();
            }
            0xF5 => {
                let i = ((a >> 5) & 0x1FF) as usize;
                put_le(&mut self.oc[i].data, (a as usize) & (LINE - 1), n, v);
            }
            _ => {
                let at = self.bsc.onchip(a, n, true);
                self.mem.advance(at);
                self.mem_write(a, n, v);
                self.dma_sync();
            }
        }
    }
}

/// P0/U0, P1 and P3 go through the caches; P2 and P4 do not.
#[inline(always)]
fn cacheable(a: u32) -> bool {
    matches!(a >> 29, 0..=4 | 6)
}

#[derive(serde::Serialize, serde::Deserialize)]
enum OcSlot {
    Cache(usize),
    Ram(usize),
}

fn le(d: &[u8; LINE], off: usize, n: usize) -> u32 {
    let mut v = 0u32;
    for k in 0..n {
        v |= (d[off + k] as u32) << (8 * k);
    }
    v
}

fn put_le(d: &mut [u8; LINE], off: usize, n: usize, v: u32) {
    for k in 0..n {
        d[off + k] = (v >> (8 * k)) as u8;
    }
}

impl<M: PhysMem> Bus for CacheBus<M> {
    #[inline(always)]
    fn read8(&mut self, a: u32) -> u8 {
        if self.at && Mmu::area(a) {
            return self.x_load(a, 1, false).0 as u8;
        }
        match self.load_fast::<1>(a) {
            Some(d) => d[0],
            None => self.load(a, 1) as u8,
        }
    }
    #[inline(always)]
    fn read16(&mut self, a: u32) -> u16 {
        if self.at && Mmu::area(a) {
            return self.x_load(a, 2, false).0 as u16;
        }
        match self.load_fast(a) {
            Some(d) => u16::from_le_bytes(d),
            None => self.load(a, 2) as u16,
        }
    }
    #[inline(always)]
    fn read32(&mut self, a: u32) -> u32 {
        if self.at && Mmu::area(a) {
            return self.x_load(a, 4, false).0;
        }
        match self.load_fast(a) {
            Some(d) => u32::from_le_bytes(d),
            None => self.load(a, 4),
        }
    }
    #[inline(always)]
    fn write8(&mut self, a: u32, v: u8) {
        if self.at && Mmu::area(a) {
            return self.x_store(a, 1, v as u32, None);
        }
        if !self.store_fast(a, [v]) {
            self.store(a, 1, v as u32)
        }
    }
    #[inline(always)]
    fn write16(&mut self, a: u32, v: u16) {
        if self.at && Mmu::area(a) {
            return self.x_store(a, 2, v as u32, None);
        }
        if !self.store_fast(a, v.to_le_bytes()) {
            self.store(a, 2, v as u32)
        }
    }
    #[inline(always)]
    fn write32(&mut self, a: u32, v: u32) {
        if self.at && Mmu::area(a) {
            return self.x_store(a, 4, v, None);
        }
        if !self.store_fast(a, v.to_le_bytes()) {
            self.store(a, 4, v)
        }
    }

    #[inline(always)]
    fn read64(&mut self, a: u32) -> (u32, u32) {
        if self.at && Mmu::area(a) {
            return self.x_load(a, 4, true);
        }
        match self.load_fast::<8>(a) {
            Some(d) => (u32::from_le_bytes(d[..4].try_into().unwrap()), u32::from_le_bytes(d[4..].try_into().unwrap())),
            None => {
                // One access: the second word comes with the first.
                let lo = self.load(a, 4);
                (lo, self.second(a.wrapping_add(4)))
            }
        }
    }
    #[inline(always)]
    fn write64(&mut self, a: u32, v: (u32, u32)) {
        if self.at && Mmu::area(a) {
            return self.x_store(a, 4, v.0, Some(v.1));
        }
        let mut d = [0u8; 8];
        d[..4].copy_from_slice(&v.0.to_le_bytes());
        d[4..].copy_from_slice(&v.1.to_le_bytes());
        if !self.store_fast(a, d) {
            self.store(a, 4, v.0);
            self.set_second(a.wrapping_add(4), v.1);
        }
    }

    /// An I-cache hit inline; the rest in [`CacheBus::fetch_slow`].
    #[inline(always)]
    fn fetch(&mut self, a: u32) -> u16 {
        if self.at && Mmu::area(a) {
            return self.x_fetch(a);
        }
        if self.ccr & ccr::ICE != 0 && self.cacheable(a) {
            let l = &self.ic[self.ic_index(a) % IC_LINES];
            let off = (a as usize) & (LINE - 1);
            if l.valid && l.tag == self.tag_of(a) && off < LINE - 1 {
                self.stats.ic_hits += 1;
                self.bsc.fetch_cached();
                return u16::from_le_bytes([l.data[off], l.data[off + 1]]);
            }
        }
        self.fetch_slow(a)
    }

    fn set_time(&mut self, now: u64) {
        self.bsc.set_now(now);
        if self.bsc.dma_shift != 0 {
            self.mem.dma_delay(std::mem::take(&mut self.bsc.dma_shift));
        }
        self.mem.advance(now);
    }

    fn set_fetch(&mut self, start: u64, due: u64, target: bool) {
        self.bsc.fetch = (start, due);
        self.bsc.fetch_target = target;
    }

    fn index_wait(&mut self, a: u32) -> u64 {
        self.bsc.index_wait(a)
    }
    fn array_made(&mut self) -> bool {
        self.bsc.array_made()
    }
    fn array_class(&mut self, slow: bool) {
        self.bsc.array_class(slow)
    }
    fn array_deferred(&mut self, now: u64) -> u64 {
        self.bsc.array_deferred(now)
    }
    fn array_branch(&self, now: u64) -> bool {
        self.bsc.array_branch(now)
    }
    fn array_target(&mut self, now: u64, waits: bool) -> u64 {
        self.bsc.array_target(now, waits)
    }
    fn array_busy(&self, now: u64) -> bool {
        self.bsc.array_busy(now)
    }

    fn delay(&mut self, n: u32) {
        self.bsc.hold += n;
        self.bsc.perf.hold_oc += n as u64;
    }

    fn fetch_hits(&mut self, a: u32) -> bool {
        // (A fill already made for this fetch, its wait still to take: a miss. The fast
        // core makes one so before it hands the step to the interpreter.)
        !self.ic_missing(a) && self.bsc.fetched.is_none()
    }
    fn fetch_ahead(&mut self, a: u32) -> Option<u64> {
        if self.at && Mmu::area(a) && !self.x_on {
            // (A line whose page is not in the ITLB is left alone.)
            let p = self.mmu.fetch_page(a, self.x_md)?;
            return self.translated(p, |s| s.fetch_ahead(a));
        }
        if self.ccr & ccr::ICE == 0 || !self.cacheable(a) {
            return None;
        }
        // Memory only: a fetch that runs on into anything else is not modelled.
        let p = self.phys(a);
        if !(matches!(p >> 24, 0x0C..=0x0F) || p < 0x0020_0000) {
            return None;
        }
        let i = self.ic_index(a);
        let tag = self.tag_of(a);
        if self.ic[i].valid && self.ic[i].tag == tag {
            return None;
        }
        let base = p & !(LINE as u32 - 1);
        self.bsc.fetch_fill(base, false);
        let data = self.mem.read_line(base);
        self.stats.ic_fills += 1;
        self.ic[i] = Line {
            key: tag,
            tag,
            valid: true,
            dirty: false,
            data,
        };
        self.ic_note(i);
        self.bsc.fetched.take()
    }

    fn take_fetched(&mut self) -> Option<(u64, bool)> {
        let uncached = self.bsc.uncached();
        self.bsc.fetched.take().map(|data| (data, uncached))
    }

    fn take_hold(&mut self) -> u32 {
        std::mem::take(&mut self.bsc.hold)
    }

    fn note_load(&mut self, a: u32, v: u32) {
        if let Some(log) = &mut self.io_log {
            log.push((a, v));
        }
    }

    fn perf(&self) -> super::timing::BusPerf {
        let s = &self.stats;
        super::timing::BusPerf {
            oc_read: s.oc_hits - s.oc_store_hits + s.oc_load_misses,
            oc_write: s.oc_store_hits + s.oc_store_misses,
            oc_read_miss: s.oc_load_misses,
            oc_write_miss: s.oc_store_misses,
            ..self.bsc.perf
        }
    }

    fn mmu_on(&self) -> bool {
        self.at
    }

    fn fault_page(&mut self, a: u32) {
        self.mmu.fault_at(a);
    }

    fn mmu_check(&mut self, a: u32, access: Access, md: bool) -> Result<(), Fault> {
        self.x_md = md;
        let r = match access {
            Access::Fetch => {
                let mut refilled = false;
                let r = self.mmu.fetch(a, md, &mut refilled);
                if refilled {
                    self.bsc.itlb_refill();
                }
                r
            }
            Access::Read => self.mmu.data(a, false, md),
            Access::Write => self.mmu.data(a, true, md),
            Access::Probe => return self.mmu.data_page(a, md).map(|_| ()).ok_or(Fault::Miss),
        };
        match r {
            Ok(_) => Ok(()),
            Err(f) => {
                // An ITLB miss searches the UTLB before the TLB miss is raised.
                if f == Fault::Miss && access == Access::Fetch {
                    self.bsc.itlb_refill();
                }
                // A data access the UTLB refuses (protection, initial page write) raises
                // its exception 4 cycles later than an address error would
                // (`hil/tests/mmu_detail` `X pv_write`, `X init_write`: 95 against 91).
                if matches!(f, Fault::Protection | Fault::InitialWrite) && access != Access::Fetch {
                    self.bsc.tlb_refused();
                }
                // A fetch the ITLB refuses (user mode, a privileged page), 3
                // (`hil/tests/mmu_user` `fetch_kernel`: 96 against 93).
                if f == Fault::Protection && access == Access::Fetch {
                    self.bsc.fetch_refused();
                }
                if f != Fault::Multiple {
                    self.mmu.fault_at(a);
                }
                Err(f)
            }
        }
    }

    fn ldtlb(&mut self) {
        self.mmu.ldtlb();
    }

    fn cache_op(&mut self, op: CacheOp, a: u32) {
        if self.at && Mmu::area(a) && !self.x_on {
            if let Some(p) = self.mmu.data_page(a, self.x_md) {
                return self.translated(p, |s| s.cache_op(op, a));
            }
        }
        if op == CacheOp::Tas {
            // A locked read and write on the bus, wherever the byte is.
            if !matches!(self.area(a), Area::P4) {
                self.bsc.tas(self.phys(a));
            }
            return;
        }
        if sq::contains(a) {
            // Only PREF means anything here: flush the queue `a` selects. The
            // external address is QACR[4:2] as bits 28:26 plus address bits 25:5.
            if op == CacheOp::Pref {
                let q = (a as usize >> 5) & 1;
                // With translation on the queue goes to the page its address has in
                // the UTLB (the CPU has asked: there is one), not to QACR's area.
                let ext = match self.at.then(|| self.mmu.data_page(a, self.x_md)).flatten() {
                    Some(p) => p.phys(a) & !(LINE as u32 - 1),
                    None => (self.qacr[q] << 24 & 0x1C00_0000) | (a & 0x03FF_FFE0),
                };
                let data = self.sq[q];
                let ready = self.mem.bus_ready(ext, LINE, true, self.bsc.access_at());
                let s = self.bsc.sq_flush_from(q, ext, ready);
                self.mem.bus_start(s);
                self.mem.write_line(ext, &data);
                self.stats.sq_flushes += 1;
            }
            return;
        }
        let Area::Cached { write_through } = self.area(a) else {
            // PREF of an address that is not cached is a read like any other.
            if op == CacheOp::Pref && self.area(a) == Area::Uncached {
                self.bsc.read(Side::Operand, self.phys(a), 4);
            }
            return;
        };
        let OcSlot::Cache(i) = self.oc_index(a) else {
            return;
        };
        let hit = self.oc_hit(i, a);
        let base = self.phys(a) & !(LINE as u32 - 1);
        // OCBI, OCBP and OCBWB wait for a fill of the line to finish. Then: two cycles
        // if the line is not there, one if it is and nothing goes to memory, and with a
        // write-back only the wait for the bus to take it.
        let dirty = hit && self.oc[i].dirty;
        match op {
            CacheOp::Pref => {
                if !hit {
                    self.oc_allocate(i, a, Some(Miss::Pref));
                }
            }
            CacheOp::Ocbi => {
                self.bsc.cache_op(hit.then_some(base), if hit { 1 } else { 2 });
                if hit {
                    self.oc[i].valid = false;
                    self.oc[i].dirty = false;
                    self.oc[i].rekey();
                }
            }
            CacheOp::Ocbp | CacheOp::Ocbwb => {
                // (A line that is there and clean holds the pipeline no longer, but leaves the
                // cache busy a cycle for the next cache instruction ([`Bsc::cache_op_busy`]):
                // 4.2 cycles a turn of `ocbwb; add; dt; bf` on the console, 6.1 where the
                // line is not there; `hil/tests/mmu_timing` "M off hit".)
                self.bsc.cache_op(hit.then_some(base), if hit { 0 } else { 2 });
                if dirty {
                    if base >> 24 == 1 {
                        // The expansion port's queue may hold it.
                        let ready = self.mem.bus_ready(base, LINE, true, self.bsc.access_at());
                        let s = self.bsc.write_back_from(base, 0, ready);
                        self.mem.bus_start(s);
                    } else {
                        self.bsc.write_back(base, 0);
                    }
                } else if hit {
                    self.bsc.cache_op_busy();
                }
                if hit {
                    self.write_back(i);
                    if op == CacheOp::Ocbp {
                        self.oc[i].valid = false;
                        self.oc[i].rekey();
                    }
                }
            }
            CacheOp::Tas => {}
            CacheOp::Movca => {
                // Allocate without a fill; the store that follows makes it dirty.
                if !hit && !write_through {
                    self.oc_allocate(i, a, None);
                    // The store is an aligned 8-byte write: its other word reads as zero
                    // (measured), the rest of the line keeps whatever it held.
                    let off = (a as usize & (LINE - 1)) & !7;
                    self.oc[i].data[off..off + 8].fill(0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 64 KB of flat little-endian RAM, addressed modulo its size.
    struct Ram(Vec<u8>);

    impl Ram {
        fn new() -> Self {
            Ram(vec![0; 1 << 16])
        }
        fn at(&self, a: u32) -> usize {
            (a & 0xFFFF) as usize
        }
    }

    impl PhysMem for Ram {
        fn read8(&mut self, a: u32) -> u8 {
            self.0[self.at(a)]
        }
        fn read16(&mut self, a: u32) -> u16 {
            self.read8(a) as u16 | (self.read8(a + 1) as u16) << 8
        }
        fn read32(&mut self, a: u32) -> u32 {
            self.read16(a) as u32 | (self.read16(a + 2) as u32) << 16
        }
        fn write8(&mut self, a: u32, v: u8) {
            let i = self.at(a);
            self.0[i] = v;
        }
        fn write16(&mut self, a: u32, v: u16) {
            self.write8(a, v as u8);
            self.write8(a + 1, (v >> 8) as u8);
        }
        fn write32(&mut self, a: u32, v: u32) {
            self.write16(a, v as u16);
            self.write16(a + 2, (v >> 16) as u16);
        }
    }

    const P1: u32 = 0x8000_0000;
    const P2: u32 = 0xA000_0000;

    fn bus(ccr_bits: u32) -> CacheBus<Ram> {
        let mut b = CacheBus::new(Ram::new());
        b.set_ccr(ccr_bits | ccr::OCI | ccr::ICI);
        b
    }

    #[test]
    fn ccr_roundtrip_hides_invalidate_bits() {
        let mut b = bus(0);
        b.write32(
            ccr::ADDR,
            ccr::OCE | ccr::CB | ccr::OCI | ccr::ICI | ccr::ICE,
        );
        assert_eq!(b.read32(ccr::ADDR), ccr::OCE | ccr::CB | ccr::ICE);
    }

    #[test]
    fn copy_back_hides_writes_from_p2_until_written_back() {
        let mut b = bus(ccr::OCE | ccr::CB);
        b.write32(P2 + 0x100, 0x1111_1111);
        assert_eq!(b.read32(P1 + 0x100), 0x1111_1111); // line allocated by the P1 read
        b.write32(P1 + 0x100, 0x2222_2222);
        assert_eq!(
            b.read32(P2 + 0x100),
            0x1111_1111,
            "dirty line not in memory"
        );
        assert_eq!(b.read32(P1 + 0x100), 0x2222_2222);
        b.cache_op(CacheOp::Ocbwb, P1 + 0x100);
        assert_eq!(b.read32(P2 + 0x100), 0x2222_2222);
        // OCBWB keeps the line: a later P2 write is not seen through P1.
        b.write32(P2 + 0x100, 0x3333_3333);
        assert_eq!(b.read32(P1 + 0x100), 0x2222_2222);
    }

    #[test]
    fn write_through_p1_reaches_memory_and_misses_do_not_allocate() {
        let mut b = bus(ccr::OCE); // CB clear: P1 is write-through
        b.write32(P1 + 0x40, 0xAABB_CCDD);
        assert_eq!(b.read32(P2 + 0x40), 0xAABB_CCDD);
        assert!(
            !b.oc.iter().any(|l| l.valid),
            "no allocation on a write miss"
        );
        b.read32(P1 + 0x40);
        b.write32(P1 + 0x40, 0x0102_0304);
        assert_eq!(b.read32(P2 + 0x40), 0x0102_0304);
        assert!(!b.oc.iter().any(|l| l.dirty));
    }

    #[test]
    fn p0_policy_follows_wt_not_cb() {
        let mut b = bus(ccr::OCE | ccr::CB); // WT clear: P0 is copy-back
        b.write32(0x200, 5);
        assert_eq!(b.read32(P2 + 0x200), 0, "copy-back in P0");
        let mut b = bus(ccr::OCE | ccr::WT);
        b.write32(P1 + 0x200, 1); // P1 with CB clear: write-through too
        b.write32(0x200, 6);
        assert_eq!(b.read32(P2 + 0x200), 6);
    }

    #[test]
    fn ocbi_discards_and_ocbp_writes_then_invalidates() {
        let mut b = bus(ccr::OCE | ccr::CB);
        b.write32(P1 + 0x80, 0x1234_5678);
        b.cache_op(CacheOp::Ocbi, P1 + 0x80);
        assert_eq!(b.read32(P2 + 0x80), 0);
        assert_eq!(b.read32(P1 + 0x80), 0, "line gone, refilled from memory");
        b.write32(P1 + 0x80, 0x9ABC_DEF0);
        b.cache_op(CacheOp::Ocbp, P1 + 0x80);
        assert_eq!(b.read32(P2 + 0x80), 0x9ABC_DEF0);
        assert!(!b.oc.iter().any(|l| l.valid));
    }

    #[test]
    fn direct_mapped_aliasing_evicts_and_writes_back() {
        let mut b = bus(ccr::OCE | ccr::CB);
        // Two addresses 16 KB apart share an entry in normal index mode.
        b.write32(P1 + 0x20, 0xAAAA_AAAA);
        b.read32(P1 + 0x4020);
        assert_eq!(
            b.read32(P2 + 0x20),
            0xAAAA_AAAA,
            "victim written back on refill"
        );
        assert_eq!(b.stats.oc_writebacks, 1);
    }

    #[test]
    fn oix_index_uses_bit_25_not_bit_13() {
        // Normal mode: bit 13 picks the half, so 0x20 and 0x2020 are different entries.
        let mut b = bus(ccr::OCE | ccr::CB);
        b.write32(P1 + 0x20, 1);
        b.read32(P1 + 0x2020);
        assert_eq!(b.stats.oc_writebacks, 0);
        // OIX: bit 13 drops out of the index, so the same pair now collides...
        let mut b = bus(ccr::OCE | ccr::CB | ccr::OIX);
        b.write32(P1 + 0x20, 1);
        b.read32(P1 + 0x2020);
        assert_eq!(b.stats.oc_writebacks, 1);
        // ...and bit 25 separates addresses that otherwise collide.
        let mut b = bus(ccr::OCE | ccr::CB | ccr::OIX);
        b.write32(P1 + 0x20, 1);
        b.read32(P1 + 0x0200_0020);
        assert_eq!(b.stats.oc_writebacks, 0);
    }

    #[test]
    fn movca_allocates_without_fill() {
        let mut b = bus(ccr::OCE | ccr::CB);
        b.write32(P2 + 0x300, 0xDEAD_BEEF);
        b.cache_op(CacheOp::Movca, P1 + 0x300);
        b.write32(P1 + 0x300, 0x1);
        assert_eq!(b.stats.oc_fills, 0);
        assert!(b.oc.iter().any(|l| l.valid && l.dirty));
        assert_eq!(
            b.read32(P2 + 0x300),
            0xDEAD_BEEF,
            "memory untouched until write-back"
        );
    }

    #[test]
    fn oci_discards_dirty_data() {
        let mut b = bus(ccr::OCE | ccr::CB);
        b.write32(P1 + 0x10, 7);
        b.write32(ccr::ADDR, ccr::OCE | ccr::CB | ccr::OCI);
        assert_eq!(b.read32(P1 + 0x10), 0);
        assert_eq!(b.read32(P2 + 0x10), 0);
    }

    #[test]
    fn disabled_cache_is_transparent() {
        let mut b = bus(0);
        b.write32(P1 + 0x10, 7);
        assert_eq!(b.read32(P2 + 0x10), 7);
        assert!(!b.oc.iter().any(|l| l.valid));
    }

    #[test]
    fn stale_instruction_until_ici() {
        let mut b = bus(ccr::ICE);
        b.write16(P2 + 0x400, 0x0009); // NOP
        assert_eq!(b.fetch(P1 + 0x400), 0x0009);
        b.write16(P2 + 0x400, 0x000B); // RTS, behind the I-cache's back
        assert_eq!(b.fetch(P1 + 0x400), 0x0009, "stale");
        b.set_ccr(ccr::ICE | ccr::ICI);
        assert_eq!(b.fetch(P1 + 0x400), 0x000B);
    }

    #[test]
    fn fetch_ignores_dirty_operand_data() {
        let mut b = bus(ccr::OCE | ccr::CB | ccr::ICE);
        b.write16(P1 + 0x500, 0x000B); // sits dirty in the O-cache
        assert_eq!(b.fetch(P1 + 0x500), 0, "fetch fills from memory");
        b.set_ccr(ccr::OCE | ccr::CB | ccr::ICE | ccr::ICI);
        b.cache_op(CacheOp::Ocbwb, P1 + 0x500);
        assert_eq!(b.fetch(P1 + 0x500), 0x000B);
    }

    #[test]
    fn p2_fetch_bypasses_the_icache() {
        let mut b = bus(ccr::ICE);
        b.write16(P2 + 0x600, 0x0009);
        assert_eq!(b.fetch(P2 + 0x600), 0x0009);
        assert!(!b.ic.iter().any(|l| l.valid));
    }

    #[test]
    fn a_line_of_ram_keeps_its_number() {
        let mut ids = IcIds::new();
        let (a, b) = ([1u8; LINE], [2u8; LINE]);
        let (ram, rom) = (0x0C01_0000 >> 10, 0x0000_0400 >> 10);
        assert_eq!(Held::place(3, rom), None);
        assert_eq!(Held::place(128 + 35, ram + 1), Some(((0x10000 >> 10) + 1) << 5 | 3));
        let x = ids.id(3, ram, &a).unwrap();
        let y = ids.id(3, ram, &b).unwrap();
        assert_ne!(x, y);
        // Back again (by the table of all contents), and once more (by what the line of
        // RAM last held).
        assert_eq!(ids.id(3, ram, &a), Some(x));
        assert_eq!(ids.id(3, ram, &a), Some(x));
        // A number is of a tag and contents, wherever under the tag they are.
        assert_eq!(ids.id(4, ram, &a), Some(x));
        assert_ne!(ids.id(3, ram + 1, &a), Some(x));
        // A copy has the numbers without what the lines of RAM held.
        let mut c = ids.clone();
        assert!(c.ram.0.is_none());
        assert_eq!(c.id(3, ram, &b), Some(y));
        // A line from anywhere else, by its last few contents.
        let r = ids.id(3, rom, &a).unwrap();
        assert_ne!(r, x);
        assert_eq!(ids.id(3, rom, &a), Some(r));
    }

    #[test]
    fn ic_index_modes_alias_as_documented() {
        let mut b = bus(ccr::ICE);
        b.write16(P2, 0x0009);
        b.write16(P2 + 0x2000, 0x000B);
        b.fetch(P1);
        b.fetch(P1 + 0x2000); // same entry (bits 12:5 equal) in normal mode
        assert_eq!(b.stats.ic_fills, 2);
        b.fetch(P1);
        assert_eq!(b.stats.ic_fills, 3, "evicted by its alias");
    }

    #[test]
    fn ora_ram_never_reaches_memory() {
        let mut b = bus(ccr::OCE | ccr::CB | ccr::ORA);
        b.write32(0x7C00_0010, 0xCAFE_F00D);
        assert_eq!(b.read32(0x7C00_0010), 0xCAFE_F00D);
        assert_eq!(b.read32(0xA000_0010), 0, "RAM mode did not write memory");
        assert_eq!(b.stats.oc_fills, 0);
        // Normal cache traffic uses the other half and cannot disturb it.
        for k in 0..64u32 {
            b.read32(P1 + k * 32);
        }
        assert_eq!(b.read32(0x7C00_0010), 0xCAFE_F00D);
    }

    #[test]
    fn address_array_reads_and_writes() {
        let mut b = bus(ccr::OCE | ccr::CB);
        b.write32(P1 + 0x2A0, 9); // entry (0x2A0 >> 5) = 21
        let e = b.read32(0xF400_0000 + 21 * 32);
        assert_eq!(e & 3, 3, "valid and dirty");
        assert_eq!(e >> 10, 0, "tag is physical bits 28:10 of 0x2A0");
        // Non-associative write replacing a dirty entry writes it back.
        b.write32(0xF400_0000 + 21 * 32, 0);
        assert_eq!(b.read32(P2 + 0x2A0), 9);
        assert!(!b.oc[21].valid);
    }

    #[test]
    fn associative_address_array_write_only_hits() {
        let mut b = bus(ccr::OCE | ccr::CB);
        b.read32(P1 + 0x40); // entry 2, tag 0
        b.write32(0xF400_0000 + 2 * 32 + 8, 0x1000 << 10 | 1); // other tag: no effect
        assert!(b.oc[2].valid);
        b.write32(0xF400_0000 + 2 * 32 + 8, 0); // matching tag, V cleared
        assert!(!b.oc[2].valid);
    }

    #[test]
    fn data_arrays_are_directly_addressable() {
        let mut b = bus(ccr::OCE | ccr::CB | ccr::ICE);
        b.write32(0xF500_0000 + 5 * 32 + 4, 0x0BAD_CAFE);
        assert_eq!(b.read32(0xF500_0000 + 5 * 32 + 4), 0x0BAD_CAFE);
        b.write32(0xF100_0000 + 7 * 32, 0x1122_3344);
        assert_eq!(b.read32(0xF100_0000 + 7 * 32), 0x1122_3344);
    }

    #[test]
    fn store_queue_flush_goes_to_the_qacr_area() {
        let mut b = bus(0);
        b.write32(sq::QACR0, 0xFFFF_FFFF);
        assert_eq!(b.read32(sq::QACR0), 0x1C, "only bits 4:2 exist");
        b.write32(sq::QACR0, 0x00); // external area 0
        b.write32(sq::QACR1, 0x0C); // bits 4:2 = 3: 0x0C00_0000 (the physical bits are 28:26)
        for i in 0..8 {
            b.write32(sq::BASE + 4 * i, 0x100 + i);
            b.write32(sq::BASE + 0x20 + 4 * i, 0x200 + i);
        }
        b.cache_op(CacheOp::Pref, sq::BASE + 0x1000); // SQ0, line offset 0x1000
        b.cache_op(CacheOp::Pref, sq::BASE + 0x20 + 0x40); // SQ1, offset 0x40 (bit 5 is the queue number)
        assert_eq!(b.mem.read32(0x1000 + 4), 0x101);
        assert_eq!(b.mem.read32(0x60 + 4), 0x201);
        assert_eq!(b.stats.sq_flushes, 2);
    }

    #[test]
    fn store_queue_flush_sends_stale_words_too() {
        let mut b = bus(0);
        for i in 0..8 {
            b.write32(sq::BASE + 4 * i, 0xAA00 + i);
        }
        b.cache_op(CacheOp::Pref, sq::BASE);
        b.write32(sq::BASE, 0xBB00);
        b.write32(sq::BASE + 4, 0xBB01);
        b.cache_op(CacheOp::Pref, sq::BASE + 0x100);
        assert_eq!(b.mem.read32(0x100 + 4), 0xBB01);
        assert_eq!(
            b.mem.read32(0x100 + 8),
            0xAA02,
            "unwritten words keep the old queue contents"
        );
    }

    #[test]
    fn interpreter_runs_through_the_cache() {
        use super::super::Cpu;
        let mut b = bus(ccr::OCE | ccr::CB | ccr::ICE);
        // mov #5,r0 ; add #1,r0 ; nop (as bytes, little-endian)
        for (i, w) in [0xE005u16, 0x7001, 0x0009].iter().enumerate() {
            b.write16(P2 + 0x1000 + i as u32 * 2, *w);
        }
        let mut cpu = Cpu::new();
        cpu.pc = P1 + 0x1000;
        cpu.run(&mut b, 2);
        assert_eq!(cpu.r[0], 6);
        assert!(b.stats.ic_fills >= 1);
    }
}
