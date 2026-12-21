//! ELF32 executables for the SH-4: what `dc-tool -x` sends to dcload-ip.
//!
//! [`Elf::parse`] reads the header, the `PT_LOAD` program headers and the
//! symbol table; [`Elf::load`] copies the segments into physical memory
//! (`vaddr & 0x1FFF_FFFF`, so a P1 link address lands in RAM) and zeroes the
//! part of each segment past its file bytes (`.bss`).
//!
//! A segment outside system RAM with nothing in the file is left alone: KOS's linker
//! script puts `.ocram` (variables in the operand cache's RAM, `0x7C00_1000`) in one, and
//! the program sets that up itself. One with file bytes cannot be loaded, and the file is
//! refused.
//!
//! dc-tool itself sends each allocated section with file contents, not the
//! segments, and leaves `.bss` alone (KOS's startup clears it). The bytes that
//! reach memory are the same; the zeroing only matters for programs that do not
//! clear their own `.bss`.

use crate::sh4::cache::PhysMem;
use std::fmt;

/// `e_machine` for SuperH.
pub const EM_SH: u16 = 42;
const PT_LOAD: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const STT_FUNC: u8 = 2;
const STT_OBJECT: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElfError {
    /// Shorter than its own headers say.
    Truncated,
    /// Not `\x7fELF`.
    NotElf,
    /// Not 32-bit little-endian, or not an SH executable.
    Unsupported(&'static str),
    /// A segment with file bytes to load that is not (all) in system RAM: its address and
    /// size in memory.
    OutsideRam { vaddr: u32, size: u32 },
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ElfError::Truncated => write!(f, "truncated ELF file"),
            ElfError::NotElf => write!(f, "not an ELF file"),
            ElfError::Unsupported(why) => write!(f, "unsupported ELF: {why}"),
            ElfError::OutsideRam { vaddr, size } => write!(f, "a segment to load at {vaddr:08x} ({size} bytes) is outside the console's 16 MB of RAM (8c000000-8cffffff)"),
        }
    }
}

impl std::error::Error for ElfError {}

/// One `PT_LOAD` segment.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// Virtual address it is linked at.
    pub vaddr: u32,
    /// Bytes from the file.
    pub data: Vec<u8>,
    /// Size in memory; past `data.len()` it is zero.
    pub memsz: u32,
}

/// A function or data symbol from `.symtab`.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub addr: u32,
    pub size: u32,
    pub func: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct Elf {
    pub entry: u32,
    pub segments: Vec<Segment>,
    /// Function and object symbols, sorted by address.
    pub symbols: Vec<Symbol>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&self, off: usize, n: usize) -> Result<&[u8], ElfError> {
        self.0.get(off..off.checked_add(n).ok_or(ElfError::Truncated)?).ok_or(ElfError::Truncated)
    }
    fn u8(&self, off: usize) -> Result<u8, ElfError> {
        Ok(self.bytes(off, 1)?[0])
    }
    fn u16(&self, off: usize) -> Result<u16, ElfError> {
        Ok(u16::from_le_bytes(self.bytes(off, 2)?.try_into().unwrap()))
    }
    fn u32(&self, off: usize) -> Result<u32, ElfError> {
        Ok(u32::from_le_bytes(self.bytes(off, 4)?.try_into().unwrap()))
    }
    fn cstr(&self, off: usize) -> Result<String, ElfError> {
        let rest = self.0.get(off..).ok_or(ElfError::Truncated)?;
        let end = rest.iter().position(|&b| b == 0).ok_or(ElfError::Truncated)?;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    }
}

/// Whether `size` bytes at `vaddr` are all in system RAM (16 MB at `0x0C00_0000`), by any
/// address but the on-chip ones.
fn in_ram(vaddr: u32, size: u32) -> bool {
    vaddr < 0xE000_0000 && (vaddr & 0x1FFF_FFFF).checked_sub(0x0C00_0000).is_some_and(|at| at as u64 + size as u64 <= 0x100_0000)
}

impl Elf {
    pub fn parse(file: &[u8]) -> Result<Elf, ElfError> {
        let r = Reader(file);
        if r.bytes(0, 4).map_err(|_| ElfError::NotElf)? != b"\x7fELF" {
            return Err(ElfError::NotElf);
        }
        if r.u8(4)? != 1 {
            return Err(ElfError::Unsupported("not 32-bit"));
        }
        if r.u8(5)? != 1 {
            return Err(ElfError::Unsupported("not little-endian"));
        }
        if r.u16(18)? != EM_SH {
            return Err(ElfError::Unsupported("not a SuperH binary"));
        }
        let entry = r.u32(24)?;
        let (phoff, shoff) = (r.u32(28)? as usize, r.u32(32)? as usize);
        let (phentsize, phnum) = (r.u16(42)? as usize, r.u16(44)? as usize);
        let (shentsize, shnum) = (r.u16(46)? as usize, r.u16(48)? as usize);

        let mut segments = Vec::new();
        for i in 0..phnum {
            let ph = phoff + i * phentsize;
            if r.u32(ph)? != PT_LOAD {
                continue;
            }
            let (offset, vaddr) = (r.u32(ph + 4)? as usize, r.u32(ph + 8)?);
            let (filesz, memsz) = (r.u32(ph + 16)? as usize, r.u32(ph + 20)?);
            if memsz == 0 {
                continue;
            }
            let size = memsz.max(filesz as u32);
            if !in_ram(vaddr, size) {
                if filesz == 0 {
                    continue;
                }
                return Err(ElfError::OutsideRam { vaddr, size });
            }
            segments.push(Segment { vaddr, data: r.bytes(offset, filesz)?.to_vec(), memsz });
        }

        let mut symbols = Vec::new();
        for i in 0..shnum {
            let sh = shoff + i * shentsize;
            if r.u32(sh + 4)? != SHT_SYMTAB {
                continue;
            }
            let (off, size) = (r.u32(sh + 16)? as usize, r.u32(sh + 20)? as usize);
            let link = r.u32(sh + 24)? as usize;
            let entsize = (r.u32(sh + 36)? as usize).max(16);
            let strtab = r.u32(shoff + link * shentsize + 16)? as usize;
            for k in 0..size / entsize {
                let s = off + k * entsize;
                let kind = r.u8(s + 12)? & 0xF;
                if kind != STT_FUNC && kind != STT_OBJECT {
                    continue;
                }
                let name = r.cstr(strtab + r.u32(s)? as usize)?;
                symbols.push(Symbol { name, addr: r.u32(s + 4)?, size: r.u32(s + 8)?, func: kind == STT_FUNC });
            }
        }
        symbols.sort_by_key(|s| s.addr);
        Ok(Elf { entry, segments, symbols })
    }

    /// Copy every segment into physical memory.
    pub fn load(&self, mem: &mut impl PhysMem) {
        for seg in &self.segments {
            let base = seg.vaddr & 0x1FFF_FFFF;
            for (i, &b) in seg.data.iter().enumerate() {
                mem.write8(base + i as u32, b);
            }
            for i in seg.data.len() as u32..seg.memsz {
                mem.write8(base + i, 0);
            }
        }
    }

    /// The symbol whose range holds `addr` (compared without the P1/P2 bits),
    /// with the offset into it: for naming a PC.
    pub fn symbolize(&self, addr: u32) -> Option<(&Symbol, u32)> {
        let a = addr & 0x1FFF_FFFF;
        let i = self.symbols.partition_point(|s| s.addr & 0x1FFF_FFFF <= a);
        self.symbols[..i].iter().rev().find(|s| {
            let off = a - (s.addr & 0x1FFF_FFFF);
            off < s.size.max(1) || (s.size == 0 && off < 0x1000)
        }).map(|s| (s, a - (s.addr & 0x1FFF_FFFF)))
    }

    /// The address of a symbol by name.
    pub fn lookup(&self, name: &str) -> Option<u32> {
        self.symbols.iter().find(|s| s.name == name).map(|s| s.addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal ELF: one PT_LOAD segment with 4 file bytes and 8 in memory,
    /// and a symbol table with one function.
    fn tiny() -> Vec<u8> {
        let mut f = vec![0u8; 0x200];
        f[..4].copy_from_slice(b"\x7fELF");
        f[4] = 1;
        f[5] = 1;
        f[6] = 1;
        let put16 = |f: &mut Vec<u8>, o: usize, v: u16| f[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let put32 = |f: &mut Vec<u8>, o: usize, v: u32| f[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put16(&mut f, 16, 2);
        put16(&mut f, 18, EM_SH);
        put32(&mut f, 24, 0x8C01_0000);
        put32(&mut f, 28, 0x40); // phoff
        put32(&mut f, 32, 0x100); // shoff
        put16(&mut f, 42, 32);
        put16(&mut f, 44, 1);
        put16(&mut f, 46, 40);
        put16(&mut f, 48, 3);
        // program header
        put32(&mut f, 0x40, PT_LOAD);
        put32(&mut f, 0x44, 0x80); // offset
        put32(&mut f, 0x48, 0x8C01_0000);
        put32(&mut f, 0x50, 4);
        put32(&mut f, 0x54, 8);
        f[0x80..0x84].copy_from_slice(&[0x0B, 0x00, 0x09, 0x00]); // rts; nop
        // section 1: symtab at 0x180, two entries (null + main), link 2
        let s1 = 0x100 + 40;
        put32(&mut f, s1 + 4, SHT_SYMTAB);
        put32(&mut f, s1 + 16, 0x180);
        put32(&mut f, s1 + 20, 32);
        put32(&mut f, s1 + 24, 2);
        put32(&mut f, s1 + 36, 16);
        // section 2: strtab at 0x1C0
        let s2 = 0x100 + 80;
        put32(&mut f, s2 + 16, 0x1C0);
        f[0x1C1..0x1C6].copy_from_slice(b"main\0");
        put32(&mut f, 0x190, 1); // name
        put32(&mut f, 0x194, 0x8C01_0000);
        put32(&mut f, 0x198, 4);
        f[0x19C] = STT_FUNC;
        f
    }

    #[test]
    fn parses_segments_entry_and_symbols() {
        let e = Elf::parse(&tiny()).unwrap();
        assert_eq!(e.entry, 0x8C01_0000);
        assert_eq!(e.segments.len(), 1);
        assert_eq!(e.segments[0].data, [0x0B, 0x00, 0x09, 0x00]);
        assert_eq!(e.segments[0].memsz, 8);
        assert_eq!(e.lookup("main"), Some(0x8C01_0000));
        let (s, off) = e.symbolize(0xAC01_0002).unwrap();
        assert_eq!((s.name.as_str(), off), ("main", 2));
        assert!(e.symbolize(0x8C01_0004).is_none());
    }

    #[test]
    fn rejects_other_files() {
        assert_eq!(Elf::parse(b"MZ\0\0").unwrap_err(), ElfError::NotElf);
        let mut f = tiny();
        f[18] = 3;
        assert!(matches!(Elf::parse(&f), Err(ElfError::Unsupported(_))));
        assert_eq!(Elf::parse(&tiny()[..0x60]).unwrap_err(), ElfError::Truncated);
    }

    #[test]
    fn segments_outside_ram() {
        let at = |vaddr: u32, filesz: u32, memsz: u32| {
            let mut f = tiny();
            for (o, v) in [(0x48, vaddr), (0x50, filesz), (0x54, memsz)] {
                f[o..o + 4].copy_from_slice(&v.to_le_bytes());
            }
            Elf::parse(&f).map(|e| e.segments.len())
        };
        // KOS's `.ocram`: nothing to load.
        assert_eq!(at(0x7C00_1000, 0, 64), Ok(0));
        assert_eq!(at(0x7C00_1000, 4, 64), Err(ElfError::OutsideRam { vaddr: 0x7C00_1000, size: 64 }));
        assert_eq!(at(0, 4, 4), Err(ElfError::OutsideRam { vaddr: 0, size: 4 }));
        // To RAM's last byte, and one past it; a size that would wrap round.
        assert_eq!(at(0x8CFF_FFF8, 4, 8), Ok(1));
        assert_eq!(at(0x0CFF_FFF8, 4, 9), Err(ElfError::OutsideRam { vaddr: 0x0CFF_FFF8, size: 9 }));
        assert!(at(0x8C01_0000, 4, u32::MAX).is_err());
    }

    #[test]
    fn load_copies_and_zeroes_bss() {
        let e = Elf::parse(&tiny()).unwrap();
        let mut dc = crate::memmap::Dreamcast::new();
        dc.ram[0x1_0004..0x1_0008].fill(0xAA);
        e.load(&mut dc);
        assert_eq!(&dc.ram[0x1_0000..0x1_0008], &[0x0B, 0x00, 0x09, 0x00, 0, 0, 0, 0]);
    }
}
