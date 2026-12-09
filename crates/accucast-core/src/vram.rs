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

/// A write to a span of VRAM whose bytes are still being worked out elsewhere (a render
/// on its thread). Nothing may see the span before the write has landed, and [`Vram`]
/// sees to that: what it writes is as if written the moment it was handed over.
pub trait Late: Send + Sync {
    /// Wait for the bytes and put them in `data` (all of VRAM, the 64-bit layout).
    fn land(self: Box<Self>, data: &mut [u8]);
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Vram {
    #[serde(with = "crate::state::bytes")]
    data: Box<[u8]>,
    /// A write on its way and its span `[start, end)` in `data`.
    #[serde(skip)]
    late: Option<(usize, usize, Box<dyn Late>)>,
    /// The pages that may have changed since [`take_changed`](Self::take_changed) was
    /// last called (all of them, at first).
    changed: Changed,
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
        Self { data: vec![0u8; VRAM_SIZE].into_boxed_slice(), late: None, changed: [u64::MAX; _] }
    }

    /// Build from a physical-layout (64-bit path) dump. Returns `None` if the
    /// slice is not exactly 8 MB.
    pub fn from_dump64(dump: &[u8]) -> Option<Self> {
        (dump.len() == VRAM_SIZE).then(|| Self { data: dump.into(), late: None, changed: [u64::MAX; _] })
    }

    /// `late` will write within `[start, end)`: it lands when something first reads or
    /// writes there (or at [`settle`](Self::settle)). A write already on its way lands
    /// first.
    pub fn defer(&mut self, start: usize, end: usize, late: Box<dyn Late>) {
        self.settle();
        self.late = Some((start, end.min(VRAM_SIZE), late));
    }

    /// Land the late write, if there is one.
    pub fn settle(&mut self) {
        if let Some((a, b, late)) = self.late.take() {
            late.land(&mut self.data);
            self.mark(a, b - a);
        }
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
        core::mem::replace(&mut self.changed, [0; _])
    }

    /// Whether a late write is still on its way.
    pub fn pending(&self) -> bool {
        self.late.is_some()
    }

    /// Before an access to `n` bytes at `o`: a late write to any of them lands.
    #[inline]
    pub fn touch(&mut self, o: usize, n: usize) {
        if let Some((a, b, _)) = &self.late
            && o < *b
            && o + n > *a
        {
            self.settle();
        }
    }

    /// A read through `&self` cannot land a write: one that needs to is the emulator's
    /// mistake (the caller had to [`touch`](Self::touch) or [`settle`](Self::settle)).
    #[inline]
    fn landed(&self, o: usize, n: usize) {
        if let Some((a, b, _)) = &self.late {
            assert!(o >= *b || o + n <= *a, "VRAM {o:#x}+{n} read with a late write to {a:#x}..{b:#x} on its way");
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
        v.defer(0x100, 0x200, Box::new(Fill(7)));
        // Outside the span: nothing lands, and the write is the caller's.
        v.at(0x200, 4).copy_from_slice(&[1; 4]);
        assert_eq!(v.read32_64(0x200), 0x0101_0101);
        assert!(v.pending());
        // Inside: the late write first, then this one over it.
        v.at(0x1FE, 4).copy_from_slice(&[2; 4]);
        assert!(!v.pending());
        assert_eq!(v.as_bytes()[0x1FC..0x204], [7, 7, 2, 2, 2, 2, 1, 1]);
        // A second one lands the first.
        v.defer(0x100, 0x200, Box::new(Fill(8)));
        v.defer(0x100, 0x200, Box::new(Fill(9)));
        assert_eq!(v.load32_32(0), 0);
        assert!(v.pending());
        assert_eq!(v.as_bytes_mut()[0x100], 9);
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
        v.defer(0x100, 0x200, Box::new(Fill(7)));
        assert_eq!(spans(&v.take_changed()).count(), 0);
        v.settle();
        assert_eq!(spans(&v.take_changed()).collect::<Vec<_>>(), [(0, 0x1000)]);
        v.as_bytes_mut();
        assert_eq!(spans(&v.take_changed()).collect::<Vec<_>>(), [(0, VRAM_SIZE)]);
    }

    #[test]
    #[should_panic(expected = "late write")]
    fn a_shared_read_of_a_span_not_landed_is_refused() {
        let mut v = Vram::new();
        v.defer(0x100, 0x200, Box::new(Fill(7)));
        v.read32_64(0x100);
    }
}
