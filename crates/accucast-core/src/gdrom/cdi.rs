//! DiscJuggler (`.cdi`) disc images: a CD's tracks one after another from the start of the
//! file, then a descriptor of the sessions and tracks at its end.
//!
//! The format has no published specification. What is read here is as two open readers
//! describe it, and where both describe a field they agree (`notes/cdi-images.md` has the
//! table of which fact comes from which):
//! DeXT's **cdirip** (GPL; `cdi.c`, `cdirip.c`), which says how to walk the descriptor for
//! versions 2, 3 and 3.5, and **libMirage**'s CDI parser (CDEmu, GPL; `images/image-cdi/
//! parser.c`, reverse-engineered from v3.5 images only), which names more of the fields
//! cdirip skips. The code here is written from those descriptions, not copied.
//!
//! - The last 8 bytes: the version (`0x80000004` 2, `0x80000005` 3, `0x80000006` 3.5) and
//!   where the descriptor is: from the start of the file for 2 and 3, from its end for 3.5.
//!   (cdirip.)
//! - The descriptor: the session count (16-bit); per session its track count (16-bit), the
//!   track blocks, and a trailer of 12 bytes (13 from version 3 on). (cdirip.)
//! - A track block: a 32-bit word, non-zero when 8 more bytes follow (DiscJuggler 3.00.780
//!   on); twice the mark `00 00 01 00 00 00 FF FF FF FF`; 4 bytes (the last the disc's track
//!   count: libMirage); the file name, its length first; 19 bytes; a 32-bit word that is
//!   `0x80000000` when 8 more bytes follow (DiscJuggler 4: the disc's capacity and the medium
//!   type, `0x98` a CD, `0x38` a DVD: libMirage); the index count (16-bit: libMirage; cdirip
//!   takes it to be 2) and the indices, the pregap and the track's length (index 1 on), in
//!   sectors; the CD-Text block count (32-bit: libMirage; cdirip takes it to be 0) and 2
//!   bytes; the mode (0 audio, 1 mode 1, 2 mode 2); 12 bytes; the start LBA (of index 1) and
//!   the sectors in the file (pregap included); 16 bytes; the sector size code (0: 2048, 1:
//!   2336, 2: 2352; 3: 2352 + 16 bytes of Q subchannel and 4: 2352 + 96 of P-W subchannel,
//!   libMirage only); 29 bytes (the track's control nibble, ISRC: libMirage); and from
//!   version 3 on 5 bytes and a 32-bit word that is `0xFFFFFFFF` when 78 more bytes follow.
//! - The track data: each track's sectors, pregap first, at the sector size of its code,
//!   from offset 0 in descriptor order. (Both.)
//!
//! What neither reader describes, or what they read differently (cdirip assumes the index and
//! CD-Text counts that libMirage reads), is refused rather than guessed: other versions, a missing mark, other index or CD-Text counts than 2 and 0,
//! other modes and size codes, a mode 2 track kept as 2048 bytes (its subheaders are
//! gone) or a mode 1 track as 2336, an audio track not kept whole, a truncated track,
//! tracks that overlap, track data past the descriptor, an open session other than the last.
//!
//! Checked against one real image (the 240p Test Suite 1.25 for Dreamcast, a v3.5 image
//! with an audio session and a mode 2 session): its ISO 9660 volume descriptor and IP.BIN
//! are where these offsets put them. Versions 2 and 3 are read as cdirip reads them but no
//! image of either has been seen.

use super::{Disc, Track, CD_DA, CD_ROM, CD_ROM_XA, SECTOR};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The image versions, as the last 8 bytes give them.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V2,
    V3,
    V35,
}

impl Version {
    fn from_word(w: u32) -> Option<Self> {
        Some(match w {
            0x8000_0004 => Version::V2,
            0x8000_0005 => Version::V3,
            0x8000_0006 => Version::V35,
            _ => return None,
        })
    }
}

/// A track's mode, as its block gives it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Audio,
    Mode1,
    /// Mode 2, CD-ROM XA (forms 1 and 2) or not: the image does not say.
    Mode2,
}

/// One track as the descriptor gives it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CdiTrack {
    pub mode: Mode,
    /// Bytes per sector in the file: 2048, 2336, 2352, 2368 or 2448.
    pub stride: usize,
    /// Sectors of pregap before index 1 (in the file, before the track's own sectors).
    pub pregap: u32,
    /// Sectors from index 1 on.
    pub length: u32,
    /// LBA of index 1.
    pub start_lba: u32,
    /// Where the track's sectors start in the file (its pregap's first).
    pub offset: u64,
}

/// What an image's descriptor says: the sessions, each its tracks.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub version: Version,
    pub sessions: Vec<Vec<CdiTrack>>,
}

const MARK: [u8; 10] = [0, 0, 1, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];

fn bad(m: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, format!("cdi: {m}"))
}

/// The descriptor, read from the front.
#[derive(serde::Serialize, serde::Deserialize)]
struct Cursor<'a> {
    d: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> std::io::Result<&[u8]> {
        let s = self.d.get(self.at..self.at + n).ok_or_else(|| bad(format!("the descriptor ends at byte {} of {}", self.at, self.d.len())))?;
        self.at += n;
        Ok(s)
    }
    fn skip(&mut self, n: usize) -> std::io::Result<()> {
        self.take(n).map(|_| ())
    }
    fn u8(&mut self) -> std::io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> std::io::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> std::io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

/// Where the descriptor is, from the last 8 bytes of a file of `len` bytes: the version and
/// the descriptor's first byte.
pub fn locate(len: u64, footer: [u8; 8]) -> std::io::Result<(Version, u64)> {
    let word = u32::from_le_bytes(footer[..4].try_into().unwrap());
    let off = u32::from_le_bytes(footer[4..].try_into().unwrap()) as u64;
    let version = Version::from_word(word).ok_or_else(|| bad(format!("version word {word:#010x}: only 2, 3 and 3.5 (0x80000004-6) are read")))?;
    let start = match version {
        Version::V35 => len.checked_sub(off),
        _ => Some(off),
    };
    match start {
        Some(s) if off != 0 && s < len.saturating_sub(8) => Ok((version, s)),
        _ => Err(bad(format!("descriptor offset {off:#x} is outside a file of {len} bytes"))),
    }
}

/// Read a descriptor (`d`, from its first byte to the end of the file, which starts at file
/// offset `data_end`): the sessions and their tracks, and where each track's data is.
pub fn parse(version: Version, d: &[u8], data_end: u64) -> std::io::Result<Image> {
    let mut c = Cursor { d, at: 0 };
    let count = c.u16()? as usize;
    if count == 0 {
        return Err(bad("no sessions".into()));
    }
    let mut sessions = Vec::new();
    let mut offset = 0u64;
    let mut number = 0;
    let mut prev_end = 0u32;
    for s in 0..count {
        let tracks = c.u16()? as usize;
        if tracks == 0 {
            // cdirip calls this an open session. Only as the last one is it plainly nothing.
            if s + 1 != count {
                return Err(bad(format!("session {} has no tracks and is not the last", s + 1)));
            }
            break;
        }
        let mut list = Vec::new();
        for _ in 0..tracks {
            number += 1;
            let t = track(&mut c, version, number, offset)?;
            if number > 99 {
                return Err(bad("more than 99 tracks".into()));
            }
            if number > 1 && t.start_lba.saturating_sub(t.pregap) < prev_end {
                return Err(bad(format!("track {number} (LBA {}, pregap {}) overlaps the one before (to {prev_end})", t.start_lba, t.pregap)));
            }
            prev_end = t.start_lba + t.length;
            offset = t.offset + (t.pregap + t.length) as u64 * t.stride as u64;
            list.push(t);
        }
        sessions.push(list);
        // The session's trailer (cdirip).
        c.skip(if version == Version::V2 { 12 } else { 13 })?;
    }
    if offset > data_end {
        return Err(bad(format!("the tracks need {offset} bytes but the data ends at {data_end}")));
    }
    Ok(Image { version, sessions })
}

/// One track block, the `number`th of the disc, its data at `offset` in the file.
fn track(c: &mut Cursor, version: Version, number: u32, offset: u64) -> std::io::Result<CdiTrack> {
    let here = |c: &Cursor, what: &str| bad(format!("track {number}: {what} (descriptor byte {})", c.at));
    if c.u32()? != 0 {
        c.skip(8)?;
    }
    for _ in 0..2 {
        if c.take(10)? != MARK {
            return Err(here(c, "no track mark"));
        }
    }
    c.skip(4)?;
    let name = c.u8()? as usize;
    c.skip(name + 19)?;
    if c.u32()? == 0x8000_0000 {
        c.skip(6)?;
        let medium = c.u16()?;
        if medium != 0x98 {
            return Err(here(c, &format!("medium type {medium:#x}, not a CD (0x98)")));
        }
    }
    let indices = c.u16()?;
    if indices != 2 {
        return Err(here(c, &format!("{indices} indices; only 2 (pregap, index 1) are read")));
    }
    let pregap = c.u32()?;
    let length = c.u32()?;
    let cdtext = c.u32()?;
    if cdtext != 0 {
        return Err(here(c, &format!("{cdtext} CD-Text blocks; images with CD-Text are not read")));
    }
    c.skip(2)?;
    let mode = match c.u32()? {
        0 => Mode::Audio,
        1 => Mode::Mode1,
        2 => Mode::Mode2,
        m => return Err(here(c, &format!("mode {m}"))),
    };
    c.skip(12)?;
    let start_lba = c.u32()?;
    let total = c.u32()?;
    c.skip(16)?;
    let stride = match c.u32()? {
        0 => 2048,
        1 => 2336,
        2 => 2352,
        3 => 2352 + 16,
        4 => 2352 + 96,
        s => return Err(here(c, &format!("sector size code {s}"))),
    };
    c.skip(29)?;
    if version != Version::V2 {
        c.skip(5)?;
        if c.u32()? == 0xFFFF_FFFF {
            c.skip(78)?;
        }
    }
    match (mode, stride) {
        (Mode::Audio, 2048 | 2336) | (Mode::Mode1, 2336) | (Mode::Mode2, 2048) => {
            return Err(here(c, &format!("{mode:?} kept as {stride}-byte sectors")));
        }
        _ => {}
    }
    if total < pregap.saturating_add(length) {
        return Err(here(c, &format!("truncated: {total} sectors in the file for {pregap} of pregap and {length}")));
    }
    if (start_lba as u64 + length as u64 + 150) >= 1 << 24 {
        return Err(here(c, &format!("LBA {start_lba} + {length} sectors is past what a frame address holds")));
    }
    Ok(CdiTrack { mode, stride, pregap, length, start_lba, offset })
}

/// Read a `.cdi` image as a CD: its tracks numbered from 1 across the sessions, each at its
/// index 1 (frame address = LBA + 150) with its sectors whole, 2352 bytes, the pregaps left
/// out (as `load_gdi` leaves them out). A sector kept as 2336 bytes (mode 2) gets its sync
/// and header; one kept as 2048 (mode 1) its sync, header, EDC and ECC as ECMA-130 lays them
/// out; subchannel data is dropped. The disc type is CD-ROM XA if a track is mode 2, else
/// CD-ROM if one is data, else CD-DA (the SPI specification's REQ_STAT puts "CD-ROM XA, CD
/// Extra" under one type; which session a drive takes the type from is not known). The
/// lead-out is where the last track ends.
pub fn load(path: &Path) -> std::io::Result<Disc> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len < 8 {
        return Err(bad("shorter than its 8-byte footer".into()));
    }
    let mut footer = [0; 8];
    f.seek(SeekFrom::Start(len - 8))?;
    f.read_exact(&mut footer)?;
    let (version, start) = locate(len, footer)?;
    let mut d = vec![0; (len - start) as usize];
    f.seek(SeekFrom::Start(start))?;
    f.read_exact(&mut d)?;
    let image = parse(version, &d, start)?;
    to_disc(&image, &mut f)
}

/// The disc an image describes, its sectors read from `f`.
pub fn to_disc<F: Read + Seek>(image: &Image, f: &mut F) -> std::io::Result<Disc> {
    let all: Vec<&CdiTrack> = image.sessions.iter().flatten().collect();
    let kind = if all.iter().any(|t| t.mode == Mode::Mode2) {
        CD_ROM_XA
    } else if all.iter().any(|t| t.mode == Mode::Mode1) {
        CD_ROM
    } else {
        CD_DA
    };
    let mut disc = Disc { kind, sessions: Vec::new(), tracks: Vec::new(), leadout: 0 };
    for s in &image.sessions {
        disc.sessions.push(disc.tracks.len() as u8 + 1);
        for t in s {
            let number = disc.tracks.len() as u8 + 1;
            let fad = t.start_lba + 150;
            let mut raw = vec![0; t.length as usize * t.stride];
            f.seek(SeekFrom::Start(t.offset + t.pregap as u64 * t.stride as u64))?;
            f.read_exact(&mut raw)?;
            let mut data = vec![0; t.length as usize * SECTOR];
            for (i, (src, s)) in raw.chunks_exact(t.stride).zip(data.chunks_exact_mut(SECTOR)).enumerate() {
                let s: &mut [u8; SECTOR] = s.try_into().unwrap();
                match t.stride {
                    2048 => mode1_sector(s, fad + i as u32, src),
                    2336 => {
                        header(s, fad + i as u32, 2);
                        s[16..].copy_from_slice(src);
                    }
                    _ => s.copy_from_slice(&src[..SECTOR]),
                }
            }
            let ctrl_adr = if t.mode == Mode::Audio { 0x01 } else { 0x41 };
            disc.leadout = fad + t.length;
            disc.tracks.push(Track { number, ctrl_adr, fad, data });
        }
    }
    Ok(disc)
}

/// The sync pattern and header (minutes, seconds, frames in BCD, then the mode) of the
/// sector at `fad` (ECMA-130 section 14).
fn header(s: &mut [u8; SECTOR], fad: u32, mode: u8) {
    let bcd = |v: u32| (v / 10 * 16 + v % 10) as u8;
    s[0] = 0;
    s[1..11].fill(0xFF);
    s[11] = 0;
    s[12..16].copy_from_slice(&[bcd(fad / 75 / 60), bcd(fad / 75 % 60), bcd(fad % 75), mode]);
}

/// A whole mode 1 sector from its 2048 bytes of user data (ECMA-130 section 14.3 and annex
/// A): sync and header, the data, the EDC over bytes 0-2063, 8 zero bytes, then the P and Q
/// parity of the Reed-Solomon product code over bytes 12-2075.
pub fn mode1_sector(s: &mut [u8; SECTOR], fad: u32, user: &[u8]) {
    header(s, fad, 1);
    s[16..2064].copy_from_slice(user);
    let e = edc(&s[..2064]);
    s[2064..2068].copy_from_slice(&e.to_le_bytes());
    s[2068..2076].fill(0);
    ecc(s);
}

/// The EDC's CRC table: x^32 + x^31 + x^16 + x^15 + x^4 + x^3 + x + 1 (ECMA-130 section
/// 14.3), least significant bit first.
const EDC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xD801_8001 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

fn edc(d: &[u8]) -> u32 {
    d.iter().fold(0, |c, &b| (c >> 8) ^ EDC_TABLE[((c ^ b as u32) & 0xFF) as usize])
}

/// Multiplication by α (`0x02`) in GF(2^8) with the primitive polynomial
/// x^8 + x^4 + x^3 + x^2 + 1 (ECMA-130 annex A).
const fn gf_times_alpha(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1D } else { 0 }
}

/// A general product in the same field, by shift and add.
const fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = gf_times_alpha(a);
        b >>= 1;
    }
    p
}

/// `x / (α + 1)` for every `x`: the step that solves the two parity equations.
const DIV_ALPHA_PLUS_1: [u8; 256] = {
    // The inverse of α + 1 = 3, found by search.
    let mut inv = 1u8;
    while gf_mul(3, inv) != 1 {
        inv += 1;
    }
    let mut t = [0u8; 256];
    let mut x = 0;
    while x < 256 {
        t[x] = gf_mul(x as u8, inv);
        x += 1;
    }
    t
};

/// The two parity symbols that close one RS vector over its data symbols `d`: with
/// A = Σ d_i and B = Σ d_i·α^(n+1-i) (n data symbols, then p0 and p1), the checks
/// p0 + p1 = A and α·p0 + p1 = B give p0 = (A + B) / (α + 1) and p1 = A + p0.
fn rs_parity(d: impl Iterator<Item = u8>) -> (u8, u8) {
    let (mut a, mut b) = (0u8, 0u8);
    for x in d {
        a ^= x;
        b = gf_times_alpha(b) ^ x; // Horner: Σ d_i·α^(n-1-i)
    }
    let b = gf_times_alpha(gf_times_alpha(b)); // two more places for p0 and p1
    let p0 = DIV_ALPHA_PLUS_1[(a ^ b) as usize];
    (p0, a ^ p0)
}

/// The P and Q parity of a mode 1 sector: the Reed-Solomon product code of ECMA-130 annex A
/// over sector bytes 12-2351, run separately on the even and odd bytes of each 16-bit word.
/// P first: 86 (26,24) column vectors over bytes 12-2075, parity at 2076-2247. Then Q, which
/// covers the P parity: 52 (45,43) diagonal vectors over bytes 12-2247, each stepping one row
/// down and one word right (88 bytes, modulo 2236), parity at 2248-2351.
fn ecc(s: &mut [u8; SECTOR]) {
    let b = &mut s[12..];
    for v in 0..86 {
        let (p0, p1) = rs_parity((0..24).map(|k| b[v + 86 * k]));
        b[2064 + v] = p0;
        b[2064 + 86 + v] = p1;
    }
    for v in 0..52 {
        let start = 86 * (v / 2) + v % 2;
        let (p0, p1) = rs_parity((0..43).map(|k| b[(start + 88 * k) % 2236]));
        b[2236 + v] = p0;
        b[2236 + 52 + v] = p1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // These build images as this module reads the format (from cdirip and libMirage) and
    // check the reading against them: they test the parser against our own reading of the
    // format, not against DiscJuggler.

    /// One track for [`image`]: mode (0-2), size code, pregap, length, start LBA.
    #[derive(Clone, Copy)]
    struct T(u32, u32, u32, u32, u32);

    fn stride(code: u32) -> usize {
        [2048, 2336, 2352, 2368, 2448].get(code as usize).copied().unwrap_or(2352)
    }

    /// A track block as described in the module docs, with DiscJuggler 4's extra 8 bytes when
    /// `dj4` and the leading word's extra 8 when `extra`.
    fn block(v: Version, t: T, dj4: bool, extra: bool) -> Vec<u8> {
        let mut b = Vec::new();
        let w = |b: &mut Vec<u8>, x: u32| b.extend(x.to_le_bytes());
        w(&mut b, extra as u32);
        if extra {
            b.extend([0xAA; 8]);
        }
        b.extend(MARK);
        b.extend(MARK);
        b.extend([0xAB, 0, 0x10, 2]);
        b.push(8);
        b.extend(b"test.cdi");
        b.extend([0; 19]);
        if dj4 {
            w(&mut b, 0x8000_0000);
            w(&mut b, 360_000);
            b.extend([0, 0, 0x98, 0]);
        } else {
            w(&mut b, 0);
        }
        b.extend(2u16.to_le_bytes());
        w(&mut b, t.2);
        w(&mut b, t.3);
        w(&mut b, 0);
        b.extend([0; 2]);
        w(&mut b, t.0);
        b.extend([0; 12]);
        w(&mut b, t.4);
        w(&mut b, t.2 + t.3);
        b.extend([0; 16]);
        w(&mut b, t.1);
        w(&mut b, if t.0 == 0 { 0 } else { 4 });
        b.extend([0; 25]);
        if v != Version::V2 {
            b.extend([0; 5]);
            w(&mut b, 0xFFFF_FFFF);
            b.extend([0; 78]);
        }
        b
    }

    /// A whole image: the sessions' tracks, each sector filled with its track number and
    /// index, then the descriptor and footer.
    fn image(v: Version, sessions: &[&[T]], dj4: bool) -> Vec<u8> {
        let mut data = Vec::new();
        let mut desc = (sessions.len() as u16).to_le_bytes().to_vec();
        let mut n = 0u8;
        for s in sessions {
            desc.extend((s.len() as u16).to_le_bytes());
            for &t in *s {
                n += 1;
                for i in 0..t.2 + t.3 {
                    let mut sec = vec![n; stride(t.1)];
                    sec[..4].copy_from_slice(&i.to_le_bytes());
                    data.extend(sec);
                }
                desc.extend(block(v, t, dj4, n == 2));
            }
            desc.extend([0; 13][..if v == Version::V2 { 12 } else { 13 }].iter());
        }
        desc.extend([0u8; 2]);
        let start = data.len() as u32;
        data.extend(&desc);
        let word = match v {
            Version::V2 => 0x8000_0004u32,
            Version::V3 => 0x8000_0005,
            Version::V35 => 0x8000_0006,
        };
        data.extend(word.to_le_bytes());
        let off = if v == Version::V35 { desc.len() as u32 + 8 } else { start };
        data.extend(off.to_le_bytes());
        data
    }

    fn read(file: &[u8]) -> std::io::Result<(Image, Disc)> {
        let len = file.len() as u64;
        let (v, start) = locate(len, file[file.len() - 8..].try_into().unwrap())?;
        let img = parse(v, &file[start as usize..], start)?;
        let disc = to_disc(&img, &mut std::io::Cursor::new(file))?;
        Ok((img, disc))
    }

    /// The usual self-booting layout: an audio session, then a mode 2 session at LBA 11702.
    const AUDIO_DATA: [&[T]; 2] = [&[T(0, 2, 150, 302, 0)], &[T(2, 1, 150, 40, 11702)]];

    #[test]
    fn reads_every_version() {
        for v in [Version::V2, Version::V3, Version::V35] {
            for dj4 in [false, true] {
                let (img, disc) = read(&image(v, &AUDIO_DATA, dj4)).unwrap();
                assert_eq!(img.version, v);
                assert_eq!(img.sessions.len(), 2);
                let t2 = &img.sessions[1][0];
                assert_eq!((t2.mode, t2.stride, t2.pregap, t2.length, t2.start_lba), (Mode::Mode2, 2336, 150, 40, 11702));
                assert_eq!(t2.offset, 452 * 2352, "after track 1's pregap and sectors");
                assert_eq!((disc.kind, disc.sessions.clone(), disc.leadout), (CD_ROM_XA, vec![1, 2], 11702 + 150 + 40));
                assert_eq!(disc.tracks.iter().map(|t| (t.number, t.ctrl_adr, t.fad)).collect::<Vec<_>>(),
                    vec![(1, 0x01, 150), (2, 0x41, 11852)]);
            }
        }
    }

    #[test]
    fn sectors_are_made_whole() {
        let (_, disc) = read(&image(Version::V35, &AUDIO_DATA, true)).unwrap();
        // Audio: as stored, from index 1 (sector 150 of the track's file data).
        let a = &disc.tracks[0];
        assert_eq!(a.data.len(), 302 * SECTOR);
        assert_eq!(&a.data[..5], &[150, 0, 0, 0, 1]);
        // Mode 2 from 2336 bytes: sync, the header of FAD 11852 (02:38:02), then the stored bytes.
        let d = &disc.tracks[1];
        assert_eq!(&d.data[..16], &[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0x02, 0x38, 0x02, 2]);
        assert_eq!(&d.data[16..21], &[150, 0, 0, 0, 2]);
        assert_eq!(&d.data[SECTOR + 12..SECTOR + 21], &[0x02, 0x38, 0x03, 2, 151, 0, 0, 0, 2]);
    }

    #[test]
    fn mode1_and_raw_tracks() {
        let s: [&[T]; 1] = [&[T(1, 0, 150, 20, 0), T(0, 4, 150, 10, 170)]];
        let (img, disc) = read(&image(Version::V3, &s, false)).unwrap();
        assert_eq!(img.sessions[0][1].offset, 170 * 2048);
        assert_eq!(disc.kind, CD_ROM);
        let m1 = &disc.tracks[0].data[..SECTOR];
        assert_eq!(&m1[12..20], &[0x00, 0x02, 0x00, 1, 150, 0, 0, 0]);
        assert_eq!(&m1[2064..2068], &edc(&m1[..2064]).to_le_bytes());
        // Raw with P-W subchannel: the first 2352 bytes of each 2448.
        let a = &disc.tracks[1].data;
        assert_eq!((a.len(), &a[..5], &a[SECTOR..SECTOR + 5]), (10 * SECTOR, &[150, 0, 0, 0, 2][..], &[151, 0, 0, 0, 2][..]));
    }

    /// The ECC of a mode 1 sector: the parity is zero when the sector is all zeros, and every
    /// P vector and Q diagonal checks (its syndromes vanish) for other contents.
    #[test]
    fn mode1_parity_checks() {
        let mut s = [0u8; SECTOR];
        let user: Vec<u8> = (0..2048u32).map(|i| (i * 7 + i / 255) as u8).collect();
        mode1_sector(&mut s, 12345, &user);
        // Syndromes: sum of the vector and sum of α^k-weighted terms, both zero.
        let mul = |mut a: u8, k: usize| {
            for _ in 0..k {
                a = a << 1 ^ if a & 0x80 != 0 { 0x1D } else { 0 };
            }
            a
        };
        for major in 0..86 {
            let (mut s0, mut s1) = (0u8, 0u8);
            for minor in 0..26 {
                let v = s[12 + major + minor * 86];
                s0 ^= v;
                s1 ^= mul(v, 25 - minor);
            }
            assert_eq!((s0, s1), (0, 0), "P vector {major}");
        }
        for major in 0..52 {
            let (mut s0, mut s1) = (0u8, 0u8);
            for minor in 0..45 {
                let i = if minor < 43 {
                    ((major >> 1) * 86 + (major & 1) + minor * 88) % 2236
                } else {
                    2236 + (minor - 43) * 52 + major
                };
                let v = s[12 + i];
                s0 ^= v;
                s1 ^= mul(v, 44 - minor);
            }
            assert_eq!((s0, s1), (0, 0), "Q diagonal {major}");
        }
    }

    /// Against a real disc's mode 1 sectors: a whole 2352-byte mode 1 track named by
    /// `ACCUCAST_MODE1_TRACK` and its first frame address `ACCUCAST_MODE1_FAD` (checked on
    /// 2026-12-04 with a GD-ROM's high-density track, every sector rebuilt byte for byte).
    #[test]
    #[ignore]
    fn mode1_sectors_as_a_real_disc() {
        let path = std::env::var("ACCUCAST_MODE1_TRACK").expect("ACCUCAST_MODE1_TRACK");
        let fad: u32 = std::env::var("ACCUCAST_MODE1_FAD").expect("ACCUCAST_MODE1_FAD").parse().unwrap();
        let mut f = std::io::BufReader::new(std::fs::File::open(path).unwrap());
        let mut real = [0u8; SECTOR];
        let (mut n, mut built) = (0u32, [0u8; SECTOR]);
        while f.read_exact(&mut real).is_ok() {
            mode1_sector(&mut built, fad + n, &real[16..2064]);
            assert!(built == real, "sector {n} (FAD {})", fad + n);
            n += 1;
        }
        assert!(n > 0);
        eprintln!("{n} sectors rebuilt exactly");
    }

    /// A real Dreamcast image named by `ACCUCAST_CDI`: prints its track table, and checks
    /// that the last session's first data track starts with IP.BIN ("SEGA SEGAKATANA") and
    /// has an ISO 9660 primary volume descriptor 16 sectors on (mode 2 form 1 user data
    /// after the 8-byte subheader, mode 1 straight after the header).
    #[test]
    #[ignore]
    fn a_real_dreamcast_image() {
        let path = std::env::var("ACCUCAST_CDI").expect("ACCUCAST_CDI");
        let mut f = std::fs::File::open(&path).unwrap();
        let len = f.metadata().unwrap().len();
        let mut footer = [0; 8];
        f.seek(SeekFrom::Start(len - 8)).unwrap();
        f.read_exact(&mut footer).unwrap();
        let (v, start) = locate(len, footer).unwrap();
        let mut d = vec![0; (len - start) as usize];
        f.seek(SeekFrom::Start(start)).unwrap();
        f.read_exact(&mut d).unwrap();
        let img = parse(v, &d, start).unwrap();
        eprintln!("{v:?}, descriptor at {start} of {len}");
        for (i, s) in img.sessions.iter().enumerate() {
            for t in s {
                eprintln!("session {} {:?}/{} pregap {} length {} LBA {} at {}", i + 1, t.mode, t.stride, t.pregap, t.length, t.start_lba, t.offset);
            }
        }
        let disc = Disc::load(Path::new(&path)).unwrap();
        eprintln!("type {} sessions {:?} lead-out FAD {}", disc.kind, disc.sessions, disc.leadout);
        let first = *disc.sessions.last().unwrap();
        let t = disc.tracks.iter().find(|t| t.number >= first && t.ctrl_adr & 0x40 != 0).expect("a data track in the last session");
        let user = |n: usize| {
            let s = &t.data[n * SECTOR..][..SECTOR];
            if s[15] == 2 { &s[24..2072] } else { &s[16..2064] }
        };
        assert_eq!(&user(0)[..15], b"SEGA SEGAKATANA");
        assert_eq!(&user(16)[..6], b"\x01CD001");
        eprintln!("IP.BIN at FAD {}, volume descriptor at FAD {}", t.fad, t.fad + 16);
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let err = |f: &[u8]| read(f).err().map(|e| e.to_string()).unwrap_or_default();
        let mut f = image(Version::V35, &AUDIO_DATA, true);
        let n = f.len();
        f[n - 8] = 7;
        assert!(err(&f).contains("version word"), "{}", err(&f));

        let s: [&[T]; 1] = [&[T(2, 0, 150, 10, 0)]];
        assert!(err(&image(Version::V35, &s, true)).contains("Mode2 kept as 2048"));
        let s: [&[T]; 1] = [&[T(0, 1, 150, 10, 0)]];
        assert!(err(&image(Version::V35, &s, true)).contains("Audio kept as 2336"));
        let s: [&[T]; 1] = [&[T(3, 2, 150, 10, 0)]];
        assert!(err(&image(Version::V35, &s, true)).contains("mode 3"));
        let s: [&[T]; 1] = [&[T(1, 5, 150, 10, 0)]];
        assert!(err(&image(Version::V35, &s, true)).contains("sector size code 5"));
        let s: [&[T]; 2] = [&[T(0, 2, 150, 302, 0)], &[T(2, 1, 150, 40, 200)]];
        assert!(err(&image(Version::V35, &s, true)).contains("overlaps"));

        // A broken mark, and track data the file does not hold.
        let mut f = image(Version::V35, &AUDIO_DATA, true);
        let at = 452 * 2352 + 190 * 2336 + 2 + 2 + 4 + 2;
        assert_eq!(f[at], 1);
        f[at] = 9;
        assert!(err(&f).contains("no track mark"), "{}", err(&f));
        let mut f = image(Version::V35, &AUDIO_DATA, true);
        f.drain(..2336);
        assert!(err(&f).contains("the data ends"), "{}", err(&f));
    }
}
