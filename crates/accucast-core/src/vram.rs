//! 8 MB PowerVR2 video RAM.
//!
//! The CLX2 sees VRAM as two 4 MB SDRAM banks. Through the *64-bit* path
//! (SH-4 area `0x0400_0000`, used for textures) the address space is linear in
//! the physical layout. Through the *32-bit* path (`0x0500_0000`, used by the
//! TA for object lists / ISP parameters / region arrays, and by the ISP/TSP for
//! framebuffer writes) consecutive 32-bit words alternate between the banks.
//!
//! We store VRAM in the 64-bit (physical) layout and translate 32-bit-path
//! addresses with [`map32`]. Hardware dumps captured by `accucast-hil` are read
//! through the 64-bit path, so they load into [`Vram`] verbatim.

#[cfg(not(feature = "std"))]
use alloc::{boxed::Box, vec};

pub const VRAM_SIZE: usize = 8 * 1024 * 1024;
pub const VRAM_MASK: u32 = (VRAM_SIZE as u32) - 1;
const BANK_BIT: u32 = (VRAM_SIZE as u32) / 2;

/// Translate an offset on the 32-bit path to an offset in the physical
/// (64-bit path) layout.
///
/// Word `w` of bank `b` (b = bit 22 of the 32-bit offset) lands at
/// `w * 8 + b * 4` in the 64-bit layout.
#[inline]
pub const fn map32(offset32: u32) -> u32 {
    let offset32 = offset32 & VRAM_MASK;
    let bank = (offset32 & BANK_BIT) >> 22;
    (offset32 & 3) | ((offset32 & (BANK_BIT - 1) & !3) << 1) | (bank << 2)
}

/// Inverse of [`map32`].
#[inline]
pub const fn unmap32(offset64: u32) -> u32 {
    let offset64 = offset64 & VRAM_MASK;
    let bank = (offset64 >> 2) & 1;
    (offset64 & 3) | ((offset64 >> 1) & (BANK_BIT - 1) & !3) | (bank << 22)
}

/// Bytes of VRAM in the 64-bit layout: those of `[start, end)`, or with `lane` only those
/// of its 32-bit words on one bank (`lane * 4` into each 8 bytes; `start` and `end` are
/// then multiples of 8): a stretch of the 32-bit path within a bank, whose words lie
/// between the other bank's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub lane: Option<u8>,
}

impl Span {
    /// All the bytes of `[start, end)`.
    pub fn all(start: usize, end: usize) -> Span {
        Span { start, end: end.min(VRAM_SIZE), lane: None }
    }

    /// The words on bank `lane` in `[start, end)` (multiples of 8).
    pub fn lane(start: usize, end: usize, lane: u8) -> Span {
        debug_assert!(start % 8 == 0 && end % 8 == 0 && lane < 2);
        Span { start, end: end.min(VRAM_SIZE), lane: Some(lane) }
    }

    /// Whether any of the `n` bytes at `o` may be among its bytes (surely, for bytes
    /// within one word; a longer stretch that reaches into `[start, end)` counts).
    #[inline]
    pub fn meets(&self, o: usize, n: usize) -> bool {
        if o >= self.end || o + n <= self.start {
            return false;
        }
        match self.lane {
            None => true,
            Some(l) => o >> 2 != (o + n - 1) >> 2 || (o >> 2) & 1 == l as usize,
        }
    }

    /// Its bytes of `from` into `to` (each all of VRAM).
    pub fn copy(&self, from: &[u8], to: &mut [u8]) {
        let (a, b) = (self.start, self.end);
        if a >= b {
            return;
        }
        match self.lane {
            None => to[a..b].copy_from_slice(&from[a..b]),
            Some(l) => {
                // (Eight bytes at a time, the lane's four taken: a loop the compiler
                // makes vector code of.)
                let mask = 0xFFFF_FFFFu64 << (32 * l as u32);
                for (t, f) in to[a..b].chunks_exact_mut(8).zip(from[a..b].chunks_exact(8)) {
                    let (old, new) = (u64::from_le_bytes((&*t).try_into().unwrap()), u64::from_le_bytes(f.try_into().unwrap()));
                    t.copy_from_slice(&(old & !mask | new & mask).to_le_bytes());
                }
            }
        }
    }
}

/// A write to a span of VRAM whose bytes are still being worked out elsewhere (a render
/// on its thread). Nothing may see the span before the write has landed, and [`Vram`]
/// sees to that: what it writes is as if written the moment it was handed over. Several
/// may be on their way (a render started before the one before it has ended): they land
/// in the order they were handed over, one never before those ahead of it.
pub trait Late: Send + Sync {
    /// Wait for the bytes and put them in `data` (all of VRAM, the 64-bit layout).
    fn land(self: Box<Self>, data: &mut [u8]);
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Vram {
    #[serde(with = "crate::state::bytes")]
    data: Box<[u8]>,
    /// The writes on their way, oldest first, each with its span of `data`.
    #[serde(skip)]
    late: Vec<(Span, Box<dyn Late>)>,
    /// A span of this copy that is not VRAM's (a copy made with a write still on its
    /// way), and whether a read through `&self` has met it ([`Vram::set_hole`]).
    #[serde(skip)]
    hole: Option<Span>,
    #[serde(skip)]
    missed: core::sync::atomic::AtomicBool,
    /// The pages that may have changed since [`take_changed`](Self::take_changed) was
    /// last called (all of them, at first), but for those where a late write landed
    /// and nothing else was written: they are `landed`'s.
    changed: Changed,
    #[serde(skip)]
    landed: Changed,
}

/// A page of VRAM for [`Changed`]: 4 KB of the 64-bit layout.
const PAGE: usize = 12;

/// Which pages of VRAM may have changed: a bit a page ([`Vram::take_changed`]).
pub type Changed = [u64; (VRAM_SIZE >> PAGE) / 64];

/// The spans `[start, end)` of the 64-bit layout that `c` marks, runs of pages as one.
pub fn spans(c: &Changed) -> impl Iterator<Item = (usize, usize)> + '_ {
    let pages = VRAM_SIZE >> PAGE;
    let set = move |p: usize| p < pages && c[p >> 6] >> (p & 63) & 1 != 0;
    let mut p = 0;
    core::iter::from_fn(move || {
        while p < pages && !set(p) {
            // (A word with nothing marked, in one step.)
            p = if c[p >> 6] >> (p & 63) == 0 { (p | 63) + 1 } else { p + 1 };
        }
        if p >= pages {
            return None;
        }
        let first = p;
        while set(p) {
            p += 1;
        }
        Some((first << PAGE, p << PAGE))
    })
}

impl Default for Vram {
    fn default() -> Self {
        Self::new()
    }
}

impl Vram {
    pub fn new() -> Self {
        Self { data: vec![0u8; VRAM_SIZE].into_boxed_slice(), late: Vec::new(), hole: None, missed: Default::default(), changed: [u64::MAX; _], landed: [0; _] }
    }

    /// Build from a physical-layout (64-bit path) dump. Returns `None` if the
    /// slice is not exactly 8 MB.
    pub fn from_dump64(dump: &[u8]) -> Option<Self> {
        (dump.len() == VRAM_SIZE).then(|| Self { data: dump.into(), late: Vec::new(), hole: None, missed: Default::default(), changed: [u64::MAX; _], landed: [0; _] })
    }

    /// `late` will write within `span` (and must write no other byte): it lands when
    /// something first reads or writes there (or at [`settle`](Self::settle)), after any
    /// write already on its way.
    pub fn defer(&mut self, span: Span, late: Box<dyn Late>) {
        self.late.push((span, late));
    }

    /// Land the late writes, if there are any.
    pub fn settle(&mut self) {
        self.land(self.late.len());
    }

    /// Land the late writes but the newest.
    pub fn settle_but_last(&mut self) {
        self.land(self.late.len().saturating_sub(1));
    }

    /// Land the `n` oldest late writes, in their order.
    #[cold]
    fn land(&mut self, n: usize) {
        for (span, late) in self.late.drain(..n) {
            late.land(&mut self.data);
            // (`mark`, with `self.late` borrowed.)
            if span.end > span.start {
                for p in span.start >> PAGE..=(span.end - 1) >> PAGE {
                    self.landed[p >> 6] |= 1 << (p & 63);
                }
            }
        }
    }

    /// The span of the newest write on its way.
    pub fn last_late(&self) -> Option<Span> {
        self.late.last().map(|l| l.0)
    }

    /// All of it as it is, to copy from, with writes on their way: what is in their
    /// spans ([`last_late`](Self::last_late), when the others have landed) is not VRAM's,
    /// and whoever copies it sees to it that nothing takes it for that
    /// ([`set_hole`](Self::set_hole)).
    pub fn bytes_but_late(&self) -> &[u8] {
        &self.data
    }

    /// This is a copy of VRAM but for `hole`, a span whose bytes were on their way when
    /// the copy was made (`None`: all of it is VRAM's). A read of any of the hole through
    /// `&self` is not refused but noted ([`missed`](Self::missed)): whoever reads the copy
    /// on those terms throws away what it made of it and reads again when the hole is
    /// filled. (A read of all of it, [`as_bytes`](Self::as_bytes), is one of the hole.)
    pub fn set_hole(&mut self, hole: Option<Span>) {
        self.hole = hole;
        *self.missed.get_mut() = false;
    }

    pub fn hole(&self) -> Option<Span> {
        self.hole
    }

    /// Whether a read has met the hole since it was set.
    pub fn missed(&self) -> bool {
        self.missed.load(core::sync::atomic::Ordering::Relaxed)
    }

    /// The bytes `[o, o + n)` may change.
    #[inline]
    fn mark(&mut self, o: usize, n: usize) {
        if n != 0 {
            for p in o >> PAGE..=(o + n - 1) >> PAGE {
                self.changed[p >> 6] |= 1 << (p & 63);
            }
        }
    }

    /// The pages written since the last call (any byte a caller could have written:
    /// [`at`](Self::at), [`as_bytes_mut`](Self::as_bytes_mut), a late write landed), for
    /// one who keeps a copy and wants only what is new. A late write still on its way is
    /// not among them.
    pub fn take_changed(&mut self) -> Changed {
        self.take_changes().1
    }

    /// [`take_changed`](Self::take_changed) in two: the pages written other than by a
    /// late write landing, and all of them. (One whose copy has the late writes' bytes
    /// already, as a renderer's has its own frames, lacks only the first.)
    pub fn take_changes(&mut self) -> (Changed, Changed) {
        let written = core::mem::replace(&mut self.changed, [0; _]);
        let mut all = core::mem::replace(&mut self.landed, [0; _]);
        all.iter_mut().zip(&written).for_each(|(a, w)| *a |= w);
        (written, all)
    }

    /// Whether a late write is still on its way.
    pub fn pending(&self) -> bool {
        !self.late.is_empty()
    }

    /// Before an access to `n` bytes at `o`: a late write to any of them lands, with
    /// those ahead of it.
    #[inline]
    pub fn touch(&mut self, o: usize, n: usize) {
        if !self.late.is_empty()
            && let Some(i) = self.late.iter().rposition(|(span, _)| span.meets(o, n))
        {
            self.land(i + 1);
        }
    }

    /// A read through `&self` cannot land a write: one that needs to is the emulator's
    /// mistake (the caller had to [`touch`](Self::touch) or [`settle`](Self::settle)).
    /// One of a copy's hole is noted.
    #[inline]
    fn landed(&self, o: usize, n: usize) {
        for (span, _) in &self.late {
            assert!(!span.meets(o, n), "VRAM {o:#x}+{n} read with a late write to {:#x}..{:#x} on its way", span.start, span.end);
        }
        if let Some(hole) = self.hole
            && hole.meets(o, n)
        {
            self.missed.store(true, core::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Physical (64-bit path) bytes. No late write may be on its way.
    pub fn as_bytes(&self) -> &[u8] {
        self.landed(0, VRAM_SIZE);
        &self.data
    }

    /// All of it, any late write landed.
    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        self.settle();
        self.changed = [u64::MAX; _];
        &mut self.data
    }

    /// `n` bytes at `o` (64-bit layout) to write, any late write to them landed.
    #[inline]
    pub fn at(&mut self, o: usize, n: usize) -> &mut [u8] {
        self.touch(o, n);
        self.mark(o, n);
        &mut self.data[o..o + n]
    }

    /// `n` bytes at `o` (64-bit layout) to read, any late write to them landed.
    #[inline]
    pub fn peek(&mut self, o: usize, n: usize) -> &[u8] {
        self.touch(o, n);
        &self.data[o..o + n]
    }

    #[inline]
    pub fn read32_64(&self, offset: u32) -> u32 {
        let o = (offset & VRAM_MASK & !3) as usize;
        self.landed(o, 4);
        u32::from_le_bytes(self.data[o..o + 4].try_into().unwrap())
    }

    /// The byte at `offset` of the 64-bit layout.
    #[inline]
    pub fn read8_64(&self, offset: u32) -> u8 {
        let o = (offset & VRAM_MASK) as usize;
        self.landed(o, 1);
        self.data[o]
    }

    #[inline]
    pub fn read32_32(&self, offset32: u32) -> u32 {
        self.read32_64(map32(offset32 & !3))
    }

    /// [`read32_32`](Self::read32_32), any late write to the word landed.
    #[inline]
    pub fn load32_32(&mut self, offset32: u32) -> u32 {
        let o = map32(offset32 & !3) as usize;
        u32::from_le_bytes(self.peek(o, 4).try_into().unwrap())
    }

    #[inline]
    pub fn write32_32(&mut self, offset32: u32, value: u32) {
        let o = map32(offset32 & !3) as usize;
        self.at(o, 4).copy_from_slice(&value.to_le_bytes());
    }

    #[inline]
    pub fn read16_32(&self, offset32: u32) -> u16 {
        let o = map32(offset32 & !1) as usize;
        self.landed(o, 2);
        u16::from_le_bytes([self.data[o], self.data[o + 1]])
    }

    #[inline]
    pub fn read8_32(&self, offset32: u32) -> u8 {
        let o = map32(offset32) as usize;
        self.landed(o, 1);
        self.data[o]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleave_known_points() {
        assert_eq!(map32(0x000000), 0x000000);
        assert_eq!(map32(0x000004), 0x000008);
        assert_eq!(map32(0x400000), 0x000004);
        assert_eq!(map32(0x400004), 0x00000C);
        assert_eq!(map32(0x3FFFFC), 0x7FFFF8);
        assert_eq!(map32(0x7FFFFF), 0x7FFFFF);
        assert_eq!(map32(0x000003), 0x000003);
    }

    #[test]
    fn map32_is_a_bijection() {
        for o in (0..VRAM_SIZE as u32).step_by(4093) {
            assert_eq!(unmap32(map32(o)), o);
            assert_eq!(map32(unmap32(o)), o);
        }
    }

    struct Fill(u8);
    impl Late for Fill {
        fn land(self: Box<Self>, data: &mut [u8]) {
            data[0x100..0x200].fill(self.0);
        }
    }

    #[test]
    fn a_late_write_lands_when_its_span_is_touched() {
        let mut v = Vram::new();
        v.defer(Span::all(0x100, 0x200), Box::new(Fill(7)));
        // Outside the span: nothing lands, and the write is the caller's.
        v.at(0x200, 4).copy_from_slice(&[1; 4]);
        assert_eq!(v.read32_64(0x200), 0x0101_0101);
        assert!(v.pending());
        // Inside: the late write first, then this one over it.
        v.at(0x1FE, 4).copy_from_slice(&[2; 4]);
        assert!(!v.pending());
        assert_eq!(v.as_bytes()[0x1FC..0x204], [7, 7, 2, 2, 2, 2, 1, 1]);
        // Two on their way to the same span: both wait, and land in their order.
        v.defer(Span::all(0x100, 0x200), Box::new(Fill(8)));
        v.defer(Span::all(0x100, 0x200), Box::new(Fill(9)));
        assert_eq!(v.load32_32(0), 0);
        assert!(v.pending());
        assert_eq!(v.last_late(), Some(Span::all(0x100, 0x200)));
        assert_eq!(v.as_bytes_mut()[0x100], 9);
    }

    struct Put(usize, usize, u8);
    impl Late for Put {
        fn land(self: Box<Self>, data: &mut [u8]) {
            data[self.0..self.1].fill(self.2);
        }
    }

    #[test]
    fn late_writes_land_in_order_and_no_sooner_than_touched() {
        let late = |v: &mut Vram, a: usize, b: usize, x: u8| v.defer(Span::all(a, b), Box::new(Put(a, b, x)));
        let mut v = Vram::new();
        v.take_changed();
        late(&mut v, 0x1000, 0x2000, 1);
        late(&mut v, 0x3000, 0x4000, 2);
        // The older one's span: it lands alone, and is marked.
        assert_eq!(v.peek(0x1800, 1), [1]);
        assert_eq!(v.last_late(), Some(Span::all(0x3000, 0x4000)));
        assert_eq!(spans(&v.take_changed()).collect::<Vec<_>>(), [(0x1000, 0x2000)]);
        // The newer one's span with an older one on its way: both, the older first
        // (where they overlap the newer one's bytes stay).
        late(&mut v, 0x3800, 0x5000, 3);
        late(&mut v, 0x6000, 0x7000, 4);
        assert_eq!(v.peek(0x4800, 1), [3]);
        assert_eq!((v.peek(0x3000, 1)[0], v.peek(0x3800, 1)[0]), (2, 3));
        assert_eq!(v.last_late(), Some(Span::all(0x6000, 0x7000)));
        // All but the newest; then all.
        late(&mut v, 0x8000, 0x9000, 5);
        v.settle_but_last();
        assert_eq!(v.last_late(), Some(Span::all(0x8000, 0x9000)));
        assert_eq!(v.read8_64(0x6000), 4);
        assert_eq!(v.bytes_but_late()[0x8000], 0);
        v.settle();
        assert!(!v.pending());
        assert_eq!(v.as_bytes()[0x8000], 5);
    }

    /// A frame written through the 32-bit path is one bank's words: the other bank's,
    /// between them, are not its span's.
    #[test]
    fn a_lane_is_every_other_word() {
        let span = Span::lane(0x1000, 0x2000, 1);
        // Words of its bank, to its ends; not the other bank's, nor beyond.
        assert!(span.meets(0x1004, 4) && span.meets(0x1FFC, 4) && span.meets(0x1005, 1) && span.meets(0x1006, 2));
        assert!(!span.meets(0x1000, 4) && !span.meets(0x1FF8, 4) && !span.meets(0x1003, 1));
        assert!(!span.meets(0xFFC, 4) && !span.meets(0x2004, 4));
        // A stretch over more than a word that reaches in counts, whichever its words.
        assert!(span.meets(0x1000, 8) && span.meets(0x1002, 4) && span.meets(0, VRAM_SIZE) && !span.meets(0x2000, 64));
        // A copy is of its own bytes.
        let from: Vec<u8> = (0..VRAM_SIZE).map(|i| (i % 251) as u8 + 1).collect();
        let mut to = vec![0u8; VRAM_SIZE];
        span.copy(&from, &mut to);
        for o in (0xFF0..0x2010).step_by(1) {
            let own = (0x1000..0x2000).contains(&o) && (o >> 2) & 1 == 1;
            assert_eq!(to[o], if own { from[o] } else { 0 }, "{o:#x}");
        }
        // With such a write on its way, the other bank's words are VRAM's own.
        let mut v = Vram::new();
        v.defer(span, Box::new(Put(0x1004, 0x1008, 9)));
        v.at(0x1000, 4).fill(1);
        assert_eq!(v.read32_64(0x1000), 0x0101_0101);
        assert!(v.pending());
        assert_eq!(v.peek(0x1004, 4), [9; 4]);
        assert!(!v.pending());
        // And a copy's hole of that kind is met only by its bank's words.
        v.set_hole(Some(span));
        v.read32_64(0x1800);
        assert!(!v.missed());
        v.read32_64(0x1804);
        assert!(v.missed());
    }

    #[test]
    fn a_read_of_a_copys_hole_is_noted() {
        let mut v = Vram::new();
        v.set_hole(Some(Span::all(0x1000, 0x2000)));
        // Beside the hole, to its very edges: nothing.
        v.read32_64(0xFFC);
        v.read8_64(0x2000);
        v.read32_32(0);
        assert!(!v.missed());
        // In it, by a byte: noted, until the hole is set again.
        v.read32_64(0x1FFC);
        assert!(v.missed());
        v.set_hole(Some(Span::all(0x1000, 0x2000)));
        assert!(!v.missed());
        v.read8_64(0x1000);
        assert!(v.missed());
        // All of it is a read of the hole; with no hole there is nothing to note.
        v.set_hole(Some(Span::all(0x1000, 0x2000)));
        v.as_bytes();
        assert!(v.missed());
        v.set_hole(None);
        v.as_bytes();
        v.read8_64(0x1000);
        assert!(!v.missed());
    }

    #[test]
    fn what_is_written_is_marked_changed() {
        let mut v = Vram::new();
        assert_eq!(spans(&v.take_changed()).collect::<Vec<_>>(), [(0, VRAM_SIZE)]);
        assert_eq!(spans(&v.take_changed()).count(), 0);
        // Reads mark nothing; a write marks its pages, one that crosses a page both.
        v.peek(0x5000, 4);
        v.load32_32(0x40);
        assert_eq!(spans(&v.take_changed()).count(), 0);
        v.at(0x1FFE, 4).fill(1);
        v.write32_32(0x40_0000, 5); // word 0 of the other bank: offset 4
        v.at(0x7F_F000, 1)[0] = 1;
        assert_eq!(spans(&v.take_changed()).collect::<Vec<_>>(), [(0, 0x3000), (0x7F_F000, 0x80_0000)]);
        // A late write is marked when it lands, not before.
        v.defer(Span::all(0x100, 0x200), Box::new(Fill(7)));
        assert_eq!(spans(&v.take_changed()).count(), 0);
        v.settle();
        assert_eq!(spans(&v.take_changed()).collect::<Vec<_>>(), [(0, 0x1000)]);
        v.as_bytes_mut();
        assert_eq!(spans(&v.take_changed()).collect::<Vec<_>>(), [(0, VRAM_SIZE)]);
        // Apart: what a late write's landing marks is not among the pages written.
        v.defer(Span::all(0x100, 0x200), Box::new(Fill(7)));
        v.at(0x4000, 1)[0] = 1;
        v.settle();
        let (written, all) = v.take_changes();
        assert_eq!(spans(&written).collect::<Vec<_>>(), [(0x4000, 0x5000)]);
        assert_eq!(spans(&all).collect::<Vec<_>>(), [(0, 0x1000), (0x4000, 0x5000)]);
        assert_eq!(v.take_changes(), ([0; _], [0; _]));
        // (A write over where one landed is a write.)
        v.defer(Span::all(0x100, 0x200), Box::new(Fill(7)));
        v.at(0x1FF, 1)[0] = 1;
        assert_eq!(spans(&v.take_changes().0).collect::<Vec<_>>(), [(0, 0x1000)]);
    }

    #[test]
    #[should_panic(expected = "late write")]
    fn a_shared_read_of_a_span_not_landed_is_refused() {
        let mut v = Vram::new();
        v.defer(Span::all(0x100, 0x200), Box::new(Fill(7)));
        v.read32_64(0x100);
    }
}
