//! The GD-ROM drive on the G1 bus: its ATA registers (`0x005F_7018`-`0x005F_709C`), the
//! Sega Packet Interface (SPI) commands sent through them, and the disc in it.
//!
//! What the drive answers is measured (`hil/tests/gd_probe`, `hil/tests/gd_dump`), but on the
//! HIL console the drive is a **GDemu** (an optical drive emulator), so the answers and the
//! times here are GDemu's ([`Profile::Gdemu`], the default). A real drive's are to be
//! measured on another console. Until then [`Profile::Gdm`] (`--drive katana`, `unlimited`,
//! `hw`) offers read times from Sega's GD-M firmware as reverse-engineered in
//! `refs/gdrom-model` (CAV speed by LBA, the step at the density boundary, readahead, a seek
//! surcharge): Sega's model of a drive, not measured on our console. `hw` puts a physical
//! drive's published speeds and access time through it, with a provisional seek curve. The
//! answers, and the G1 DMA's time, stay GDemu's in every profile.
//!
//! The disc the probes saw is a CD-R (the dcload-ip image, two sessions, CD-ROM XA), so the
//! answers for a CD are GDemu's as measured; a `.cdi` image ([`cdi`]) is presented the same
//! way. A GD-ROM's are not measured (see [`Disc::load_gdi`]), nor a real drive's for a CD; a
//! CD is timed by the same profiles, which for the GD-M ones model a GD-ROM's areas, not a
//! CD's speed (`notes/cdi-images.md`).
//!
//! Registers (byte access, the data register 16-bit; manual section 4.1.1.1):
//!
//! | Offset | Read | Write |
//! |---|---|---|
//! | `0x18` | alternate status (does not clear the interrupt) | device control (bit 1 nIEN) |
//! | `0x80` | data | data |
//! | `0x84` | error (sense key in bits 7-4) | features (bit 0: DMA) |
//! | `0x88` | interrupt reason (bit 0 CoD, bit 1 IO) | sector count |
//! | `0x8C` | drive state (bits 3-0) and disc type (bits 7-4) | |
//! | `0x90`/`0x94` | byte count | byte count limit |
//! | `0x98` | drive select | drive select |
//! | `0x9C` | status (clears the interrupt) | command |
//!
//! A packet command, as measured: writing `0xA0` sets DRQ at once (status `0x58`, reason 1)
//! with no interrupt; after the 12 packet bytes the drive is busy (`0x80`); then either data
//! (status `0x58`, reason 2, byte count = what it sends, interrupt) and, once it is read,
//! completion (`0x50`, reason 3, interrupt), or completion straight away. A command that
//! fails completes with `0x11` (CHECK), the sense key in the error register and DRDY clear
//! until a command succeeds; the error register keeps its value through later successes.
//! After data, the byte count register reads the limit the host wrote again. By DMA
//! (features bit 0) the drive stays busy (`0x80`) with reason 2 and no interrupt while the
//! G1 DMA takes the data, the byte count counting down from the whole transfer; after the
//! last byte, reason 3, byte count 0, `0x50` and one interrupt.
//!
//! A read's data reach the host as the drive has them ([`Stream`], `hil/tests/gd_time` on the
//! GDemu): by PIO a DRQ for each piece (the next busy until the drive has it), by DMA the G1
//! DMA moving each piece once the drive has it ([`Gdrom::dma_plan`]). The GDemu's pieces are
//! four sectors whatever the byte count limit; the GD-M profiles spread the model's transfer
//! time over the sectors.
//!
//! ATA commands that are not PACKET, as measured (`hil/tests/gd_ata`, `hil/hw/gd_ata.txt`;
//! the drive answers the same whichever device the drive select register names, and that
//! register reads back what was written): IDENTIFY DEVICE (`0xEC`, what KOS's
//! `g1_ata_scan` sends with the slave selected) is aborted: an interrupt within 200 cycles,
//! the drive still busy; then `0x11` (CHECK, DRDY clear), ABRT in the error register and
//! reason 3, the byte count registers as the host left them (no ATAPI signature in them). IDENTIFY PACKET DEVICE (`0xA1`)
//! gives 80 bytes by PIO whatever the byte count limit (`0x58`, reason 2, byte count
//! `0x50`, interrupt), then `0x50`, reason 3 and a second interrupt. NOP (`0x00`) ends in
//! `0x51` (DRDY kept), ABRT, reason 3, an interrupt; the drive was busy about 10,400 cycles
//! for it once and under 9,400 another time, which is not modelled (it is at once here).
//!
//! Not measured, and modelled as stated: the drive at power-on (ready, standby, at once);
//! soft reset and other ATA commands (complete with no data); by PIO, data in
//! transfers of at most the host's byte count limit; the sense codes of a bad session
//! number or an unknown command (ILLEGAL REQUEST, 0x24 and 0x20); CD_READ's expected-type
//! field is not checked.

use std::path::Path;

pub mod cdi;

pub const BASE: u32 = 0x005F_7000;
pub const END: u32 = 0x005F_70FF;

const ALT: u32 = 0x18;
const DATA: u32 = 0x80;
const ERROR: u32 = 0x84;
const IREASON: u32 = 0x88;
const SECNUM: u32 = 0x8C;
const BCL: u32 = 0x90;
const BCH: u32 = 0x94;
const DSEL: u32 = 0x98;
const STATUS: u32 = 0x9C;

const BSY: u8 = 0x80;
const DRDY: u8 = 0x40;
const DSC: u8 = 0x10;
const DRQ: u8 = 0x08;
const CHECK: u8 = 0x01;

/// Drive states, as the sector number register and REQ_STAT give them.
pub mod state {
    pub const BUSY: u8 = 0;
    pub const PAUSE: u8 = 1;
    pub const STANDBY: u8 = 2;
    pub const NODISC: u8 = 7;
}

pub const SECTOR: usize = 2352;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub number: u8,
    /// Control (bits 7-4) and ADR (bits 3-0), as in the TOC.
    pub ctrl_adr: u8,
    /// Frame address of the first sector (LBA + 150).
    pub fad: u32,
    /// Whole sectors.
    pub data: Vec<u8>,
}

impl Track {
    fn sectors(&self) -> u32 {
        (self.data.len() / SECTOR) as u32
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Disc {
    /// Disc type nibble ([`CD_DA`], [`CD_ROM`], [`CD_ROM_XA`], [`GDROM`]).
    pub kind: u8,
    /// The first track of each session.
    pub sessions: Vec<u8>,
    pub tracks: Vec<Track>,
    /// Frame address of the lead-out.
    pub leadout: u32,
}

/// Disc type nibbles, as REQ_STAT and the sector number register give them (Sega's SPI
/// specification, REQ_STAT: 0 CD-DA, 1 CD-ROM, 2 "CD-ROM XA, CD Extra", 3 CD-I, 8 GD-ROM).
/// The HIL console's GDemu reported 2 for the dcload-ip CD-R image (`gd_dump`).
pub const CD_DA: u8 = 0;
pub const CD_ROM: u8 = 1;
pub const CD_ROM_XA: u8 = 2;
/// Disc type nibble of a GD-ROM.
pub const GDROM: u8 = 8;
/// Where a GD-ROM's high-density area starts (LBA 45000).
pub const HD_FAD: u32 = 45150;

impl Disc {
    /// Read a disc: a `.gdi` file (see [`load_gdi`](Self::load_gdi)), a DiscJuggler `.cdi`
    /// image (a CD; see [`cdi::load`]), or a directory with `disc.txt` (lines `type N`,
    /// `session N FIRST_TRACK`, `track N CTRL_ADR(hex) FAD FILE`, `leadout FAD`; `#`
    /// comments) and the track files.
    pub fn load(path: &Path) -> std::io::Result<Disc> {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gdi")) {
            return Self::load_gdi(path);
        }
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cdi")) {
            return cdi::load(path);
        }
        let dir = path;
        let bad = |m: String| std::io::Error::new(std::io::ErrorKind::InvalidData, m);
        let text = std::fs::read_to_string(dir.join("disc.txt"))?;
        let mut d = Disc { kind: 0, sessions: Vec::new(), tracks: Vec::new(), leadout: 0 };
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let w: Vec<&str> = line.split_whitespace().collect();
            let num = |i: usize| w.get(i).and_then(|s| s.parse::<u32>().ok()).ok_or_else(|| bad(format!("disc.txt: {line}")));
            match w[0] {
                "type" => d.kind = num(1)? as u8,
                "session" => d.sessions.push(num(2)? as u8),
                "leadout" => d.leadout = num(1)?,
                "track" => {
                    let ctrl_adr = w.get(2).and_then(|s| u8::from_str_radix(s, 16).ok()).ok_or_else(|| bad(format!("disc.txt: {line}")))?;
                    let file = w.get(4).ok_or_else(|| bad(format!("disc.txt: {line}")))?;
                    let data = std::fs::read(dir.join(file))?;
                    if data.len() % SECTOR != 0 {
                        return Err(bad(format!("{file}: not whole {SECTOR}-byte sectors")));
                    }
                    d.tracks.push(Track { number: num(1)? as u8, ctrl_adr, fad: num(3)?, data });
                }
                _ => return Err(bad(format!("disc.txt: {line}"))),
            }
        }
        Ok(d)
    }

    /// A GD-ROM image as a `.gdi` lists it: the track count, then per track its number,
    /// first LBA, type (4 data, 0 audio), sector size and file (quoted if it has spaces),
    /// and an offset. Only whole 2352-byte sectors are taken. The disc is a GD-ROM: the
    /// tracks from [`HD_FAD`] on are its high-density area, a second session.
    ///
    /// Not measured (the HIL console's GDemu has not served a GD-ROM image to the
    /// probes): the two areas' TOCs, the sessions and the lead-outs are as the format
    /// is generally described, the high-density lead-out at the end of the last track.
    pub fn load_gdi(path: &Path) -> std::io::Result<Disc> {
        let bad = |m: String| std::io::Error::new(std::io::ErrorKind::InvalidData, m);
        let dir = path.parent().unwrap_or(Path::new("."));
        let text = std::fs::read_to_string(path)?;
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let count: usize = lines.next().and_then(|l| l.parse().ok()).ok_or_else(|| bad("gdi: no track count".into()))?;
        let mut d = Disc { kind: GDROM, sessions: vec![1], tracks: Vec::new(), leadout: 0 };
        for line in lines.take(count) {
            // Fields, a quoted file name kept whole.
            let mut w: Vec<String> = Vec::new();
            let mut rest = line;
            while let Some(c) = rest.chars().next() {
                if c.is_whitespace() {
                    rest = rest.trim_start();
                } else if c == '"' {
                    let end = rest[1..].find('"').ok_or_else(|| bad(format!("gdi: {line}")))?;
                    w.push(rest[1..1 + end].to_string());
                    rest = &rest[end + 2..];
                } else {
                    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                    w.push(rest[..end].to_string());
                    rest = &rest[end..];
                }
            }
            let num = |i: usize| w.get(i).and_then(|s| s.parse::<u32>().ok()).ok_or_else(|| bad(format!("gdi: {line}")));
            let (number, lba, kind, size) = (num(0)?, num(1)?, num(2)?, num(3)?);
            if size as usize != SECTOR {
                return Err(bad(format!("gdi: track {number} has {size}-byte sectors; only {SECTOR} are read")));
            }
            let file = w.get(4).ok_or_else(|| bad(format!("gdi: {line}")))?;
            let data = std::fs::read(dir.join(file))?;
            if data.len() % SECTOR != 0 {
                return Err(bad(format!("{file}: not whole {SECTOR}-byte sectors")));
            }
            let fad = lba + 150;
            if fad >= HD_FAD && d.sessions.len() == 1 {
                d.sessions.push(number as u8);
            }
            d.tracks.push(Track { number: number as u8, ctrl_adr: if kind == 4 { 0x41 } else { 0x01 }, fad, data });
        }
        d.leadout = d.tracks.last().map_or(0, |t| t.fad + t.sectors());
        Ok(d)
    }

    /// The tracks of one area (`hd`: the high-density one), and its lead-out. A CD has one
    /// area, which both give.
    fn area(&self, hd: bool) -> (Vec<&Track>, u32) {
        if self.kind != GDROM {
            return (self.tracks.iter().collect(), self.leadout);
        }
        let ts: Vec<&Track> = self.tracks.iter().filter(|t| (t.fad >= HD_FAD) == hd).collect();
        let lo = ts.last().map_or(0, |t| t.fad + t.sectors());
        (ts, lo)
    }

    fn track_of(&self, fad: u32) -> Option<&Track> {
        self.tracks.iter().find(|t| fad >= t.fad && fad < t.fad + t.sectors())
    }

    fn sector(&self, fad: u32) -> Option<&[u8]> {
        let t = self.track_of(fad)?;
        let o = (fad - t.fad) as usize * SECTOR;
        Some(&t.data[o..o + SECTOR])
    }

    /// The TOC as GET_TOC sends it for an area (`hd`: the high-density one): 99 entries,
    /// then the first and last track and the lead-out, four bytes each. On a CD both
    /// areas give the same.
    pub fn toc(&self, hd: bool) -> Vec<u8> {
        let mut out = vec![0xFF; 408];
        let (tracks, leadout) = self.area(hd);
        for t in &tracks {
            let i = 4 * (t.number as usize - 1);
            out[i] = t.ctrl_adr;
            out[i + 1..i + 4].copy_from_slice(&t.fad.to_be_bytes()[1..]);
        }
        if let (Some(first), Some(last)) = (tracks.first(), tracks.last()) {
            out[396..400].copy_from_slice(&[first.ctrl_adr, first.number, 0, 0]);
            out[400..404].copy_from_slice(&[last.ctrl_adr, last.number, 0, 0]);
            out[404] = last.ctrl_adr;
            out[405..408].copy_from_slice(&leadout.to_be_bytes()[1..]);
        }
        out
    }
}

/// How long the drive takes, by whose drive it is.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    /// GDemu, as measured on the HIL console (`hil/tests/gd_probe`): no seek cost.
    #[default]
    Gdemu,
    /// The read-time model of Sega's GD-M, the GD-ROM emulator of the Katana dev kits
    /// (firmware `gm2_7_0c.fsh`), as reverse-engineered in `refs/gdrom-model` (`notes.md`
    /// and its reference implementation `gdrom_drive.py`, which [`Gdm`] follows but for
    /// readahead, where it follows the notes' firmware listing). Not measured on our console,
    /// which has a GDemu: it is what Sega's firmware charged, the timing Katana-era software
    /// was tuned against, or, with [`Speed::Hw`] and [`Seek::Stroke`], a physical drive's
    /// published figures put through the same machinery.
    Gdm(Gdm),
}

impl Profile {
    /// The names `--drive` takes, in the order of [`Profile::named`].
    pub const NAMES: [&'static str; 4] = ["gdemu", "katana", "unlimited", "hw"];

    /// `gdemu` ([`Profile::Gdemu`]); `katana`, `unlimited` and `hw`: [`Profile::Gdm`] with
    /// [`Speed::Katana`], [`Speed::Unlimited`] and [`Speed::Hw`] ([`Gdm::new`]).
    pub fn named(name: &str) -> Option<Profile> {
        Some(match name {
            "gdemu" => Profile::Gdemu,
            "katana" => Profile::Gdm(Gdm::new(Speed::Katana)),
            "unlimited" => Profile::Gdm(Gdm::new(Speed::Unlimited)),
            "hw" => Profile::Gdm(Gdm::new(Speed::Hw)),
            _ => return None,
        })
    }

    /// How a read of sectors of `lens` bytes each, from frame address `fad`, reaches the
    /// host, the packet having come at `now`: in pieces, each with the cycle the drive has
    /// it. `cont`: the read starts where the last one ended. The GD-M profiles charge it by
    /// where the head was ([`Head`], which they move) and return the model's account of the
    /// read, for diagnostics.
    fn read_plan(self, head: &mut Head, cont: bool, now: u64, fad: u32, lens: &[usize]) -> (Stream, Option<ReadTime>) {
        let n = lens.len();
        let ends: Vec<usize> = lens.iter().scan(0, |e, l| { *e += l; Some(*e) }).collect();
        match self {
            // The HIL console's GDemu (`hil/tests/gd_time` size and dma, dcload-ip CD-R): the
            // data come in pieces of four sectors. The first is offered after a time that
            // depends on the read's length ([`GDEMU_FIRST`]), less [`GDEMU_AHEAD`] when the
            // read continues the last one (it read a sector ahead); each later piece follows
            // [`GDEMU_SECTOR`] a sector after the one before ([`GDEMU_LAST`] less for the
            // last), but no sooner than [`GDEMU_REFILL`] a sector after the host has taken
            // all of the one before (it fills its buffer only once it is empty).
            Profile::Gdemu => {
                let mut pieces = Vec::new();
                let mut ready = now + GDEMU_FIRST[n.min(6) - 1] - if cont { GDEMU_AHEAD } else { 0 };
                for (j, first) in (0..n).step_by(4).enumerate() {
                    let k = (n - first).min(4);
                    let mut refill = 0;
                    if j > 0 {
                        ready += GDEMU_SECTOR * k as u64;
                        if first + k == n {
                            ready -= GDEMU_LAST;
                        }
                        refill = GDEMU_REFILL * k as u64;
                    }
                    pieces.push(Piece { end: ends[first + k - 1], ready, refill });
                }
                (Stream { pieces, whole_pieces: true, drained: 0, done_pio: 0, done_dma: GDEMU_DONE_DMA }, None)
            }
            // The GD-M model's time for the read, its transfer part spread evenly over the
            // sectors after the rest (readahead, seek): each sector is the host's as the model
            // has finished reading it (`[INFER]`: the notes say what a read costs, not when
            // within it the host sees data). At least [`COMMAND_CYCLES`] to the first.
            Profile::Gdm(m) => {
                let t = m.read(head, fad.saturating_sub(150), n as u32);
                let total = ms_to_cycles(t.ms).max(COMMAND_CYCLES);
                let transfer = ms_to_cycles(t.transfer_ms).min(total);
                let start = now + total - transfer;
                let pieces = (0..n)
                    .map(|i| Piece { end: ends[i], ready: (start + transfer * (i as u64 + 1) / n as u64).max(now + COMMAND_CYCLES), refill: 0 })
                    .collect();
                (Stream { pieces, whole_pieces: false, drained: 0, done_pio: 0, done_dma: 0 }, Some(t))
            }
        }
    }
}

/// GDemu: cycles from the packet to the first piece of a read of 1, 2, ... 6 or more sectors
/// (`gd_time` size, cold; PIO and DMA agree). The first piece is four sectors at most, but
/// for five and six it comes later still: the GDemu reads one or two sectors more first.
const GDEMU_FIRST: [u64; 6] = [133_000, 194_300, 262_000, 322_100, 370_000, 408_900];
/// GDemu: how much sooner the first piece comes when the read starts where the last ended
/// (the mean over 1 to 64 sectors, 54k-71k each).
const GDEMU_AHEAD: u64 = 62_700;
/// GDemu: cycles a sector between pieces when the host keeps up (by DMA: a piece every
/// 258,500-267,000 cycles).
const GDEMU_SECTOR: u64 = 65_000;
/// GDemu: how much sooner the last piece comes (216,400 after the one before for a whole
/// piece, where the others take 260,000).
const GDEMU_LAST: u64 = 43_500;
/// GDemu: cycles a sector from the host's taking the last byte of a piece to the next being
/// offered (by PIO: 22,500, 44,000, 65,000 and 87,000 for one to four sectors).
const GDEMU_REFILL: u64 = 21_750;
/// GDemu: cycles from a DMA read's last byte to completion. (After a PIO read's last word
/// it completes at once: within the 270-430 cycles of the probe's next status reads.)
const GDEMU_DONE_DMA: u64 = 176;

/// The G1 DMA from the drive: cycles from `SB_GDST` to its first byte, and per byte while
/// the drive has data (`gd_time` dma on the GDemu: `SB_GDLEND` counts 2,048 bytes every
/// 32,600 cycles within a piece, 8,192 in 130,450), as a fraction.
pub const G1_DMA_START: u64 = 150;
const G1_DMA_PER_BYTE: (u64, u64) = (398, 25);

/// Cycles the G1 DMA takes for `n` bytes the drive has ready.
fn g1_cycles(n: usize) -> u64 {
    n as u64 * G1_DMA_PER_BYTE.0 / G1_DMA_PER_BYTE.1
}

/// A piece of a read's data as the drive offers it: where it ends (bytes from the start of
/// the data), the cycle the drive has it, and how long after the host has taken all of the
/// piece before it the drive can offer it (the GDemu fills its buffer only once it is
/// empty).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub end: usize,
    pub ready: u64,
    pub refill: u64,
}

/// How a read's data reach the host.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
struct Stream {
    pieces: Vec<Piece>,
    /// By PIO, a DRQ is one piece whatever the byte count limit (the GDemu's 8 KB);
    /// otherwise as much as the drive has, up to the limit.
    whole_pieces: bool,
    /// When the host took the last byte of the piece before.
    drained: u64,
    /// Cycles from the host's taking the last byte to completion, by PIO and by DMA.
    done_pio: u64,
    done_dma: u64,
}

impl Stream {
    /// The piece holding byte `at`, where it starts, and when it is (or was) offered.
    fn piece(&self, at: usize) -> (usize, usize, u64) {
        let i = self.pieces.iter().position(|p| p.end > at).unwrap_or(self.pieces.len() - 1);
        let start = if i == 0 { 0 } else { self.pieces[i - 1].end };
        let p = self.pieces[i];
        (i, start, p.ready.max(self.drained + p.refill))
    }
}

/// A G1 DMA's course: segments of (first cycle, last cycle, bytes moved before, after),
/// each a stretch while the drive has data. For `SB_GDLEND` while it runs.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct DmaPlan {
    segs: Vec<(u64, u64, usize, usize)>,
}

impl DmaPlan {
    /// When the last byte has moved.
    pub fn end(&self) -> u64 {
        self.segs.last().map_or(0, |s| s.1)
    }
    /// Bytes moved by cycle `t`, in the 32-byte steps `SB_GDLEND` counts in.
    pub fn moved(&self, t: u64) -> usize {
        let mut n = 0;
        for &(a, b, from, to) in &self.segs {
            if t >= b {
                n = to;
            } else if t > a {
                n = from + (((t - a) * G1_DMA_PER_BYTE.1 / G1_DMA_PER_BYTE.0) as usize & !31).min(to - from);
                break;
            } else {
                break;
            }
        }
        n
    }
}

/// What IDENTIFY PACKET DEVICE returns: the HIL console's GDemu's 80 bytes
/// (`hil/hw/gd_ata.txt`), in every profile (`[INFER]` for a real drive, whose block has the
/// same places: the maker at 16, the model at 32, the firmware's version at 48).
const IDENTIFY: [u8; 80] = *b"\x20\x20\x20\0\0\0\0\0\0\0\0\0\0\0\0\0SE              CD-ROM DRIVE    6.42            \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

/// What a command other than a read takes, in every profile: GDemu's, as measured
/// (`gd_probe`). `[INFER]` for the GD-M profiles: `notes.md` gives the GD-M no time for
/// these, nor for a read its model charges 0 ms (a read of up to one sector with
/// [`Speed::Unlimited`]); this is the floor then, so that the drive is busy at all.
const COMMAND_CYCLES: u64 = 4_000;

/// GET_SCD's time to its data: the GDemu's 24.97 ms (`gd_time` spin). `[INFER]` for a real
/// drive, whose subcode comes every 13.3 ms (SPI 8.2, CD_SCD).
const SCD_CYCLES: u64 = 4_981_000;

/// Milliseconds as CPU cycles at [`crate::spg::CPU_HZ`] (199,500 a millisecond, exactly).
fn ms_to_cycles(ms: u32) -> u64 {
    ms as u64 * crate::spg::CPU_HZ / 1000
}

// The GD-M model's constants, with the confidence `notes.md` gives each: `[EXACT]` read
// from the firmware's literal pools, `[INFER]` structure clear but a value or unit not,
// `[OPEN]` not recovered, `[EXT]`/`[HW]` a published figure for the physical drive.

/// Bytes of user data in a sector, the unit of the model's rates.
const USER_BYTES: i64 = 2048;
/// First LBA of the high-density area (`notes.md` §1.2) `[EXACT]`. The firmware's, 150
/// sectors before the [`HD_FAD`] the disc images use (LBA 45000): that gap holds no
/// sectors on a GD-ROM, so no read falls in it either way. See [`Gdm::read`] for the LBA
/// the model is given.
pub const GDM_HD_LBA: u32 = 44_850;
/// Last usable LBA (`notes.md` §1.2) `[EXACT]`; past it the firmware logs "Tried to seek
/// past end of Disc". What it then charges is not in the notes; the speed past it is taken
/// as at it (`[OPEN]`, unreachable from a real GD-ROM image).
pub const GDM_LAST_LBA: u32 = 549_511;
/// GD-M single-density speed, sectors a second: 4x (`notes.md` §1.2, literal `0x012C`)
/// `[EXACT]`.
const EMU_SD_SPEED: u32 = 300;
/// GD-M high-density speed at the area's inner edge: 7.2x, not the published 6x
/// (`notes.md` §1.2, literal `0x021C`) `[EXACT]`.
const EMU_HD_BASE: u32 = 540;
/// Sectors a second the GD-M's speed gains across the high-density area, linear in LBA and
/// clamped (`notes.md` §1.2, literal `0x01CC`) `[EXACT]`.
const EMU_HD_GAIN: u32 = 460;
/// The span the gain is spread over (`notes.md` §1.2, literal `0x07B94A`) `[EXACT]`; it runs
/// past [`GDM_LAST_LBA`], so the last sector reads at 998 a second (13.3x), not 1000.
const EMU_HD_NORM: u32 = 506_186;
/// The GD-M's rate in "No Speed Restrictions" mode, bytes a millisecond (about 24x): the
/// SCSI host link's limit, not the media's (`notes.md` §1.1, `ctx[0x1924] = 0x0E66` on the
/// `BlockSpeed == 0` path) `[EXACT]`.
const EMU_UNLIMITED_BPM: u32 = 3686;
/// The most milliseconds one read is charged (`notes.md` §3.4, `0x2710`) `[EXACT]`.
const EMU_MAX_MS: i64 = 10_000;
/// The most parts the firmware splits a read into (`notes.md` §3: index reset past 48)
/// `[EXACT]`. Splitting only at the density boundary makes at most two, so the cap never
/// acts; kept because the reference script has it.
const EMU_MAX_PARTS: usize = 49;
/// The readahead window, sectors: a part starting at most this far past where the last part
/// started is charged readahead (`notes.md` §3.3, `mov #45`) `[EXACT]` as a number. The
/// firmware reads its window from a host parameter (`ctx[0x194C]`, `[OPEN]`); 45 is the
/// listing's and the reference script's value.
const EMU_READAHEAD: i64 = 45;
/// Readahead milliseconds above which the firmware flags "CacheStalled" (`notes.md` §3.3)
/// `[EXACT]`. Reported only; it changes no time. Inside the window a part starts at most 44
/// sectors past the last one's end, so only [`Speed::Unlimited`]'s rate (44 * 3686 >> 11 =
/// 79 ms) can pass it; the CAV rates top out at 44 * 2043 >> 11 = 43.
const EMU_STALL_MS: i64 = 44;
/// Default seek threshold, sectors: the firmware's value on its untimed path
/// (`ctx[0x1934] = 18000`, `notes.md` §3.5) `[EXACT]`; on the timed path the host supplies
/// it (`[OPEN]`).
const EMU_SEEK_THRESHOLD: u32 = 18_000;
/// Physical drive, single-density area: 4x (`notes.md` §1.1, Sega's Dev Box System
/// Architecture) `[EXT]`.
const HW_SD_SPEED: u32 = 300;
/// Physical drive, high-density inner edge: 6x `[EXT]`.
const HW_HD_INNER: u32 = 450;
/// Physical drive, high-density outer edge: 12x `[EXT]`.
const HW_HD_OUTER: u32 = 900;
/// Physical drive access time at one third of the stroke: "<= 250 ms" (`notes.md` §1.1, §4,
/// Sega's Dev Box System Architecture) `[EXT]`, taken as exactly 250.
const HW_ACCESS_US: u64 = 250_000;
/// The fixed part of a [`Seek::Stroke`] seek, µs: half a revolution at the published 2000
/// rpm (30 ms a turn, `notes.md` §1.1 `[EXT]`; the GD-M's candidate `MicrosPerTrack` of
/// 30000 µs agrees, §4), the average wait for the sector once on track. Provisional: the
/// split of the 250 ms between settling and travel is our choice, not a published figure.
const HW_SETTLE_US: u64 = 15_000;
/// The travel term's scale, µs at full stroke: `(250 - 15) ms * sqrt(3)`, so that one third
/// of the stroke (`sqrt(1/3)` of it) costs 250 ms with the settle time. 407,031 µs.
const HW_SEEK_FULL_US: u64 = ((HW_ACCESS_US - HW_SETTLE_US) * (HW_ACCESS_US - HW_SETTLE_US) * 3).isqrt();

/// The media rate a [`Gdm`] model reads at.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    /// The GD-M's "Real Katana Speed" CAV curve (`notes.md` §1.2, firmware `0x2CFB8`)
    /// `[EXACT]`: 300 sectors a second (4x) in the single-density area, then a step to 540
    /// (7.2x) at [`GDM_HD_LBA`], rising linearly in LBA to 998 (13.3x).
    Katana,
    /// The GD-M's "No Speed Restrictions": a flat 3686 bytes a millisecond everywhere
    /// (`notes.md` §1.3) `[EXACT]`. The notes say this mode has no seek delays; the
    /// reference script still charges it readahead (as here) and the seek surcharge if one
    /// is set.
    Unlimited,
    /// A physical drive's published figures (`notes.md` §1.1, §4) `[EXT]`: 4x in the
    /// single-density area, 6x to 12x linear in LBA across the high-density area. A
    /// parameterisation, not a physical derivation (the published 2000 rpm and 12x do not
    /// reconcile on a 60 mm disc, §1.2). `--drive hw` pairs it with [`Seek::Stroke`]; its
    /// 128 KB buffer is not modelled beyond the GD-M's readahead.
    Hw,
}

/// How a [`Gdm`] model charges a seek.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// The GD-M firmware's flat surcharge (`notes.md` §3.4) `[INFER]`: `penalty_ms` when a
    /// part starts at least `threshold` sectors from where the last part started
    /// (`ctx[0x1930]`, `ctx[0x1934]`). The penalty is `[OPEN]` (the host supplies it, its
    /// value not recovered); `--drive katana` and `unlimited` use 0 with threshold 18,000,
    /// the firmware's untimed path and the reference script's choice, so they have **no
    /// seek cost**. The notes' fuller seek model (FullStroke, Accn, Decn, SDToHD, ...: §5
    /// item 2) is not recovered.
    Surcharge { threshold: u32, penalty_ms: u32 },
    /// A provisional physical-drive seek, **not measured**: real numbers are to come from
    /// measuring a real drive. From the one published figure, at most 250 ms at one third of
    /// the stroke (`notes.md` §1.1) `[EXT]`, in the usual shape of an optical drive's seek:
    /// a fixed settle time plus travel growing with the square root of the stroke fraction,
    /// `15 ms + 407.031 ms * sqrt(f)` ([`HW_SETTLE_US`], [`HW_SEEK_FULL_US`]), rounded to
    /// the millisecond: 250 ms at f = 1/3, 422 ms at full stroke.
    ///
    /// `f` is the LBA distance from the end of the last read over the whole LBA span, 0 to
    /// [`GDM_LAST_LBA`]. The notes give no usable LBA-to-radius relation (§1.2: the
    /// published rpm and speeds do not reconcile), so LBA stands in for radius, though the
    /// two density areas pack sectors differently and the gap between them holds none.
    /// Charged forward and back alike, but not for a part that starts where the last read
    /// ended or inside the readahead window; not for the first read either (where the head
    /// starts is unknown).
    Stroke,
}

/// The GD-M model: a read is split at the density boundary, and each part costs its
/// transfer at the media rate where it starts, plus readahead for a short hop forward, plus
/// a seek (`notes.md` §3, after `gdrom_drive.py`'s `GDROMDrive.plan_read`/`read_time_ms`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gdm {
    pub speed: Speed,
    /// Charge readahead (`notes.md` §3.3; the script's `emulate_readahead`).
    pub readahead: bool,
    pub seek: Seek,
}

/// Where the GD-M model's head is, carried from read to read: the start of the last part
/// read (firmware `ctx[0x1910]`, "last LB"; none before the first read) and the sector after
/// its end (`ctx[0x1918]`, "previous LB (running read position)") (`notes.md` §3, and the
/// reference script's `_last_lb`, `_prev_lb`). Not the same as the drive's REQ_STAT position,
/// which starts at the first track.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Head {
    last_lb: Option<u32>,
    prev_lb: u32,
}

/// The GD-M model's account of one read, as its "Delay Report" gives it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadTime {
    /// The read's time, ms: the parts' sum, clamped to 10,000.
    pub ms: u32,
    pub parts: u32,
    pub transfer_ms: u32,
    pub readahead_ms: u32,
    pub seek_ms: u32,
    /// A part's readahead passed the stall threshold ("CacheStalled").
    pub stalled: bool,
}

/// A [`Seek::Stroke`] seek of `d` sectors, ms.
fn stroke_seek_ms(d: u32) -> i64 {
    let span = GDM_LAST_LBA as u64;
    // sqrt(d / span) in 1/65536ths.
    let root = (((d as u64).min(span) << 32) / span).isqrt();
    ((HW_SETTLE_US + HW_SEEK_FULL_US * root / 65536 + 500) / 1000) as i64
}

impl Gdm {
    /// The model `--drive` gives each rate: readahead on; for [`Speed::Hw`] the provisional
    /// [`Seek::Stroke`], for the GD-M's own rates its recovered surcharge (threshold 18,000,
    /// 0 ms).
    pub const fn new(speed: Speed) -> Gdm {
        let seek = match speed {
            Speed::Hw => Seek::Stroke,
            Speed::Katana | Speed::Unlimited => Seek::Surcharge { threshold: EMU_SEEK_THRESHOLD, penalty_ms: 0 },
        };
        Gdm { speed, readahead: true, seek }
    }

    /// The media rate at an LBA: sectors a second, and bytes a millisecond
    /// (`BlockSpeed * 2048 / 1000`, `notes.md` §1.2 `[EXACT]`).
    pub fn block_speed(self, lba: u32) -> (u32, u32) {
        let lba = lba.min(GDM_LAST_LBA);
        let bpm = |s: u32| s * 2048 / 1000;
        let speed = match self.speed {
            Speed::Unlimited => return (EMU_UNLIMITED_BPM * 1000 / 2048, EMU_UNLIMITED_BPM),
            Speed::Katana if lba < GDM_HD_LBA => EMU_SD_SPEED,
            Speed::Katana => EMU_HD_BASE + ((lba - GDM_HD_LBA) as u64 * EMU_HD_GAIN as u64 / EMU_HD_NORM as u64).min(EMU_HD_GAIN as u64) as u32,
            Speed::Hw if lba < GDM_HD_LBA => HW_SD_SPEED,
            Speed::Hw => {
                // The script rounds a float, `round(450 + frac * 450)`; this is the same in
                // integers (round half up, and no LBA lands on a half: the span is odd).
                let (off, span) = ((lba - GDM_HD_LBA) as u64, (GDM_LAST_LBA - GDM_HD_LBA) as u64);
                HW_HD_INNER + ((2 * off * (HW_HD_OUTER - HW_HD_INNER) as u64 + span) / (2 * span)) as u32
            }
        };
        (speed, bpm(speed))
    }

    /// Charge a read of `nlb` sectors from `lba`, and move the head past it.
    ///
    /// The drive's CD_READ gives a frame address; the model is given `FAD - 150`, the usual
    /// LBA (`[INFER]`: the notes do not say which address the firmware's "LB" is; FAD - 300
    /// would put its density boundary on the disc images' LBA 45000, but changes no read's
    /// time by more than the gain's rounding).
    ///
    /// Each part costs:
    /// * transfer, `nlb * 2048 / BytesPerMilli` ms (`notes.md` §3.2, firmware `0x2D640`)
    ///   `[EXACT]`; the firmware then scales it by a host factor (`ctx[0x1940]`, perhaps the
    ///   "+/- 5%" mode) whose constant is `[OPEN]`: not applied, as in the script;
    /// * readahead (`notes.md` §3.3, firmware `0x2D566`), as the firmware listing there has
    ///   it: only when the part starts inside the window, `last < lb <= last + 45` with
    ///   `last` the start of the last part (`ctx[0x1910]`), `delta * BytesPerMilli >> 11`
    ///   ms with `delta = ctx[0x191C] - ctx[0x1918]`; nothing outside the window. The
    ///   arithmetic is `[EXACT]`. `[INFER]`: `ctx[0x191C]` ("current LB") is taken as this
    ///   part's start and `ctx[0x1918]` ("previous LB, running read position") as the end of
    ///   the last read, as the reference script maps them, so `delta` is the sectors skipped
    ///   between the two; §3.4 also has a running time total accumulated into `ctx[0x1918]`,
    ///   which would make it something else. A part starting inside the last read (a
    ///   negative `delta`) is charged 0, its sectors already read (`[INFER]`). The listing's
    ///   "minus `ctx[0x194C]` when the window flag is set" is not modelled (`[OPEN]`: when
    ///   the flag `ctx[0x1950]` clears is not in the notes). The first read is charged none,
    ///   as in the script (`ctx[0x1910]` starts at -1, but `ctx[0x1918]`'s start is not
    ///   given).
    ///
    ///   The posted script (`gdrom_drive.py` `readahead_ms`/`plan_read`) inverts the
    ///   condition: it charges `max(delta - 45, 0)` for every part, so a jump forward past
    ///   the window costs, up to the 10-second clamp, and one inside it nothing. The listing
    ///   is followed because its arithmetic is marked `[EXACT]`, and because the script's
    ///   own docstring ("sectors already inside the readahead window are free") describes
    ///   the listing's behaviour, not the script's;
    /// * a seek, by [`Seek`].
    ///
    /// The sum is clamped to 10,000 ms (`notes.md` §3.4) `[EXACT]`. The per-part position
    /// map of §3.6 (`[OPEN]` units) is not part of the script's time and is not modelled.
    pub fn read(self, head: &mut Head, lba: u32, nlb: u32) -> ReadTime {
        let mut t = ReadTime::default();
        let (mut cur, mut remaining) = (lba, nlb);
        let (mut transfer, mut readahead, mut seek) = (0i64, 0i64, 0i64);
        while remaining > 0 {
            let chunk = if t.parts as usize == EMU_MAX_PARTS - 1 || cur >= GDM_HD_LBA {
                remaining
            } else {
                remaining.min(GDM_HD_LBA - cur)
            };
            let (_, bpm) = self.block_speed(cur);
            transfer += chunk as i64 * USER_BYTES / bpm as i64;
            let in_window = head.last_lb.is_some_and(|last| last < cur && cur as i64 <= last as i64 + EMU_READAHEAD);
            if self.readahead && in_window {
                let delta = cur as i64 - head.prev_lb as i64;
                let ms = (delta.max(0) * bpm as i64) >> 11;
                readahead += ms;
                t.stalled |= ms > EMU_STALL_MS;
            }
            if let Some(last) = head.last_lb {
                seek += match self.seek {
                    Seek::Surcharge { threshold, penalty_ms } if cur.abs_diff(last) >= threshold => penalty_ms as i64,
                    Seek::Surcharge { .. } => 0,
                    Seek::Stroke if cur == head.prev_lb || in_window => 0,
                    Seek::Stroke => stroke_seek_ms(cur.abs_diff(head.prev_lb)),
                };
            }
            t.parts += 1;
            head.prev_lb = cur + chunk;
            head.last_lb = Some(cur);
            cur += chunk;
            remaining -= chunk;
        }
        let clamp = |v: i64| v.min(u32::MAX as i64) as u32;
        (t.transfer_ms, t.readahead_ms, t.seek_ms) = (clamp(transfer), clamp(readahead), clamp(seek));
        t.ms = (transfer + readahead + seek).min(EMU_MAX_MS) as u32;
        t
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Phase {
    Idle,
    /// Collecting the 12 packet bytes.
    Packet(Vec<u8>),
    /// Busy until the answer at `pending`.
    Busy,
    /// Data to the host: what is left, and where the current transfer ends; for a read, how
    /// the drive has it ([`Stream`]).
    DataIn {
        buf: Vec<u8>,
        at: usize,
        end: usize,
        #[serde(default)]
        stream: Option<Stream>,
    },
    /// Data from the host (SET_MODE): bytes still expected, into the mode block at `start`.
    DataOut { start: usize, got: Vec<u8>, len: usize },
}

/// What the drive does when the busy time ends.
#[derive(serde::Serialize, serde::Deserialize)]
enum Answer {
    Data(Vec<u8>),
    /// A read's data, the bytes of each sector (turned into a [`Answer::Stream`] by the
    /// profile).
    Read { buf: Vec<u8>, lens: Vec<usize> },
    /// A read's data, offered as the drive has it.
    Stream(Vec<u8>, Stream),
    /// Offer the next of a read's data, now that the drive has it.
    Offer,
    /// Data by PIO in one transfer, whatever the features and the byte count limit say
    /// (IDENTIFY PACKET DEVICE).
    Pio(Vec<u8>),
    Done,
    /// An ATA command the drive does not have.
    Abort,
    Fail { key: u8, asc: u8 },
    Receive { start: usize, len: usize },
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Gdrom {
    #[serde(skip)]
    pub disc: Option<Disc>,
    /// Whose timing the drive has (`accucast --drive`).
    pub profile: Profile,
    /// Where the GD-M model's head is ([`Profile::Gdm`] only).
    head: Head,
    status: u8,
    error: u8,
    ireason: u8,
    /// The byte count limit the host wrote.
    bc_host: u16,
    /// The byte count of the transfer in progress.
    bc: u16,
    features: u8,
    sector_count: u8,
    devctl: u8,
    dsel: u8,
    intrq: bool,
    state: u8,
    /// The head's position (next sector), for REQ_STAT.
    pos: u32,
    sense: (u8, u8),
    mode: [u8; 32],
    phase: Phase,
    /// When the busy drive answers, and with what.
    pending: Option<(u64, Answer)>,
    /// Commands and packets it did not know: for diagnostics.
    pub unknown: Vec<u8>,
    /// The first packets received, with the cycle each arrived: for diagnostics.
    pub history: Vec<(u64, [u8; 12])>,
    /// The first changes of phase: (cycle, what), for diagnostics.
    pub events: Vec<(u64, String)>,
    /// The cycle of the last access or advance.
    now: u64,
    /// A packet's own answer time, where it has one (GET_SCD), in place of the profile's.
    #[serde(default)]
    answer_after: Option<u64>,
    /// The frame address after the last read, for one that continues it.
    #[serde(default)]
    last_end: Option<u32>,
    /// What the drive has done, for measuring the emulator.
    #[serde(skip)]
    pub stats: DriveStats,
    /// When the command in progress was sent.
    #[serde(skip)]
    started: Option<u64>,
}

/// Counts of what the drive has done (for measuring the emulator; `boot`'s host-time lines).
#[derive(Clone, Copy, Debug, Default)]
pub struct DriveStats {
    /// Commands (ATA or packet) sent.
    pub commands: u64,
    /// CD_READs, and their sectors.
    pub reads: u64,
    pub sectors: u64,
    /// CPU cycles from commands' sending to their completion.
    pub busy: u64,
    /// The CPU's reads of the drive's registers other than the data port, and of the data
    /// port.
    pub reg_reads: u64,
    pub data_reads: u64,
}

/// REQ_MODE's block as the drive returns it (GDemu's identification string).
const MODE: [u8; 32] = *b"\x00\x00\x00\x00\x00\xb4\x19\x00\x00\x08SE      Rev 6.42990316";

impl Gdrom {
    pub fn new(disc: Option<Disc>) -> Self {
        let state = if disc.is_some() { state::STANDBY } else { state::NODISC };
        let pos = disc.as_ref().and_then(|d| d.tracks.first()).map_or(0, |t| t.fad);
        Self {
            disc,
            profile: Profile::default(),
            head: Head::default(),
            status: DRDY | DSC,
            error: 0,
            ireason: 3,
            bc_host: 0,
            bc: 0,
            features: 0,
            sector_count: 0,
            devctl: 0,
            dsel: 0,
            intrq: false,
            state,
            pos,
            sense: (0, 0),
            mode: MODE,
            phase: Phase::Idle,
            pending: None,
            unknown: Vec::new(),
            history: Vec::new(),
            events: Vec::new(),
            now: 0,
            answer_after: None,
            last_end: None,
            stats: DriveStats::default(),
            started: None,
        }
    }

    /// The interrupt line to Holly (`ISTEXT` bit 0): the drive's INTRQ unless nIEN masks it.
    pub fn irq(&self) -> bool {
        self.intrq && self.devctl & 2 == 0
    }

    /// When the drive next changes by itself.
    pub fn next_event(&self) -> Option<u64> {
        self.pending.as_ref().map(|p| p.0)
    }

    /// Run the drive up to cycle `now`.
    pub fn advance(&mut self, now: u64) {
        self.now = now;
        if self.pending.as_ref().is_some_and(|p| p.0 <= now) {
            let (_, a) = self.pending.take().unwrap();
            self.answer(a);
        }
    }

    fn disc_byte(&self) -> u8 {
        self.state | self.disc.as_ref().map_or(0, |d| d.kind << 4)
    }

    pub fn read(&mut self, off: u32) -> u16 {
        if off == DATA {
            self.stats.data_reads += 1;
        } else {
            self.stats.reg_reads += 1;
        }
        match off {
            ALT => self.status as u16,
            STATUS => {
                self.intrq = false;
                self.status as u16
            }
            DATA => self.read_data(),
            ERROR => self.error as u16,
            IREASON => self.ireason as u16,
            SECNUM => self.disc_byte() as u16,
            BCL => self.byte_count() & 0xFF,
            BCH => self.byte_count() >> 8,
            DSEL => self.dsel as u16,
            _ => 0,
        }
    }

    fn byte_count(&self) -> u16 {
        if matches!(self.phase, Phase::DataIn { .. } | Phase::DataOut { .. }) { self.bc } else { self.bc_host }
    }

    pub fn write(&mut self, off: u32, v: u16, now: u64) {
        self.now = now;
        match off {
            ALT => self.devctl = v as u8,
            DATA => self.write_data(v, now),
            ERROR => self.features = v as u8,
            IREASON => self.sector_count = v as u8,
            BCL => self.bc_host = (self.bc_host & 0xFF00) | (v & 0xFF),
            BCH => self.bc_host = (self.bc_host & 0x00FF) | (v & 0xFF) << 8,
            DSEL => self.dsel = v as u8,
            STATUS => self.command(v as u8, now),
            _ => {}
        }
    }

    fn command(&mut self, c: u8, now: u64) {
        self.intrq = false;
        self.stats.commands += 1;
        self.started = Some(now);
        match c {
            0xA0 => {
                self.status = (self.status & DRDY) | DSC | DRQ;
                self.ireason = 1;
                self.phase = Phase::Packet(Vec::with_capacity(12));
            }
            // NOP: aborts the command in progress (the boot ROM sends it to drop the rest
            // of a read it needs only part of): ABRT and the sense key in the error register,
            // CHECK in the status, and an interrupt, at once (the ATA standard; measured on
            // the console's GDemu, `hil/tests/gd_ata`: status 0x51, error 0x04).
            0x00 => {
                self.note("nop: abort".into());
                self.pending = None;
                self.phase = Phase::Idle;
                self.error = self.sense.0 << 4 | 0x04;
                self.status = (self.status & DRDY) | DSC | CHECK;
                self.ireason = 3;
                self.intrq = true;
            }
            0xEC => {
                self.busy(now, None, Answer::Abort);
                // (The interrupt is there before the drive stops being busy.)
                self.intrq = true;
            }
            0xA1 => self.busy(now, None, Answer::Pio(IDENTIFY.to_vec())),
            _ => {
                if c != 0x08 && c != 0xEF {
                    self.unknown.push(c);
                }
                self.busy(now, None, Answer::Done);
            }
        }
    }

    /// Busy until the answer, for as long as the profile says: `read` is a CD_READ's first
    /// frame address and sector count.
    fn busy(&mut self, now: u64, read: Option<(u32, u32)>, a: Answer) {
        self.status = BSY;
        self.phase = Phase::Busy;
        if let Answer::Read { buf, lens } = a {
            let fad = read.map_or(0, |r| r.0);
            self.stats.reads += 1;
            self.stats.sectors += lens.len() as u64;
            let cont = self.last_end == Some(fad);
            self.last_end = Some(fad + lens.len() as u32);
            if lens.is_empty() {
                self.pending = Some((now + COMMAND_CYCLES, Answer::Done));
                return;
            }
            let (stream, t) = self.profile.read_plan(&mut self.head, cont, now, fad, &lens);
            if let Some(t) = t {
                self.note(format!("read {fad}+{}: {} ms ({} parts: transfer {}, readahead {}, seek {}{})", lens.len(),
                    t.ms, t.parts, t.transfer_ms, t.readahead_ms, t.seek_ms, if t.stalled { ", stalled" } else { "" }));
            }
            self.pending = Some((stream.pieces[0].ready, Answer::Stream(buf, stream)));
            return;
        }
        let cycles = self.answer_after.take().unwrap_or(COMMAND_CYCLES);
        self.pending = Some((now + cycles, a));
    }

    fn write_data(&mut self, v: u16, now: u64) {
        match &mut self.phase {
            Phase::Packet(p) => {
                p.extend(v.to_le_bytes());
                if p.len() == 12 {
                    let p = std::mem::take(p);
                    if self.history.len() < 4096 {
                        self.history.push((now, p.as_slice().try_into().unwrap()));
                    }
                    let (read, a) = self.packet(&p);
                    self.busy(now, read, a);
                }
            }
            Phase::DataOut { start, got, len } => {
                got.extend(v.to_le_bytes());
                if got.len() >= *len {
                    let (start, got) = (*start, std::mem::take(got));
                    for (i, b) in got.iter().enumerate() {
                        if let Some(m) = self.mode.get_mut(start + i) {
                            *m = *b;
                        }
                    }
                    self.complete();
                }
            }
            _ => {}
        }
    }

    fn read_data(&mut self) -> u16 {
        let now = self.now;
        let Phase::DataIn { buf, at, end, stream } = &mut self.phase else { return 0 };
        if *at >= *end {
            // No DRQ: nothing offered.
            return 0;
        }
        let w = u16::from_le_bytes([buf.get(*at).copied().unwrap_or(0), buf.get(*at + 1).copied().unwrap_or(0)]);
        *at += 2;
        if *at >= *end {
            if let Some(s) = stream {
                s.drained = now;
            }
            if *at >= buf.len() {
                let after = stream.as_ref().map_or(0, |s| s.done_pio);
                self.finish(after);
            } else {
                self.transfer();
            }
        }
        w
    }

    /// The command's data all taken: complete `after` cycles later (busy until then).
    fn finish(&mut self, after: u64) {
        if after == 0 {
            self.complete();
        } else {
            self.status = BSY;
            self.phase = Phase::Busy;
            self.pending = Some((self.now + after, Answer::Done));
        }
    }

    /// Offer the host the data from where it is: by PIO a transfer of at most the byte count
    /// limit (a read's next piece, by the [`Stream`], or, if the drive does not have it yet,
    /// busy until it does); by DMA all of it, the G1 DMA keeping to the stream
    /// ([`Gdrom::dma_plan`]).
    fn transfer(&mut self) {
        let now = self.now;
        let dma = self.features & 1 != 0;
        let limit = if self.bc_host == 0 { 0xFFFE } else { self.bc_host as usize & !1 };
        let Phase::DataIn { buf, at, end, stream } = &mut self.phase else { return };
        let (len, from) = (buf.len(), *at);
        let n = match stream {
            _ if dma => len - from,
            None => (len - from).min(limit).max(2),
            Some(s) => {
                let (i, start, offer) = s.piece(from);
                if from == start && offer > now {
                    *end = from;
                    self.status = BSY;
                    self.pending = Some((offer, Answer::Offer));
                    return;
                }
                if s.whole_pieces {
                    s.pieces[i].end - from
                } else {
                    // What the drive has by now, from this piece on.
                    let has = s.pieces[i..].iter().take_while(|p| p.ready <= now).last().map_or(s.pieces[i].end, |p| p.end);
                    (has - from).min(limit).max(2)
                }
            }
        };
        self.bc = n.min(0xFFFF) as u16;
        *end = from + n;
        self.ireason = 2;
        if self.features & 1 != 0 {
            // By DMA the drive stays busy, with no interrupt, the byte count counting down as
            // the G1 DMA takes the data (`gd_probe` DMA).
            self.status = BSY;
            self.intrq = false;
        } else {
            self.status = DRDY | DSC | DRQ;
            self.intrq = true;
        }
    }

    /// The registers and the phase, for diagnostics.
    pub fn describe(&self) -> String {
        let phase = match &self.phase {
            Phase::Idle => "idle".to_string(),
            Phase::Packet(p) => format!("packet ({} bytes)", p.len()),
            Phase::Busy => format!("busy until {:?}", self.pending.as_ref().map(|p| p.0)),
            Phase::DataIn { buf, at, end, .. } => format!("data in {at}/{} (transfer ends {end})", buf.len()),
            Phase::DataOut { got, len, .. } => format!("data out {}/{len}", got.len()),
        };
        format!("status {:02x} reason {} error {:02x} features {:02x} intrq {} devctl {:02x} state {:02x}, {phase}",
            self.status, self.ireason, self.error, self.features, self.intrq, self.devctl, self.disc_byte())
    }

    /// Whether the drive has data waiting for a G1 DMA.
    pub fn dma_ready(&self) -> bool {
        self.features & 1 != 0 && matches!(self.phase, Phase::DataIn { .. })
    }

    /// How many bytes are left for the DMA.
    pub fn dma_left(&self) -> usize {
        match &self.phase {
            Phase::DataIn { buf, at, .. } => buf.len() - at,
            _ => 0,
        }
    }

    /// The course of a G1 DMA of `max` bytes started at cycle `start`: [`G1_DMA_START`],
    /// then [`g1_cycles`] for each stretch of the data, each waiting until the drive has it.
    pub fn dma_plan(&self, start: u64, max: usize) -> DmaPlan {
        let Phase::DataIn { buf, at, stream, .. } = &self.phase else { return DmaPlan::default() };
        let stop = (*at + max).min(buf.len());
        let mut t = start + G1_DMA_START;
        let mut plan = DmaPlan::default();
        let Some(s) = stream else {
            plan.segs.push((t, t + g1_cycles(stop - at), *at, stop));
            return plan;
        };
        let (mut pos, mut drained) = (*at, s.drained);
        while pos < stop {
            let i = s.pieces.iter().position(|p| p.end > pos).unwrap();
            let start = if i == 0 { 0 } else { s.pieces[i - 1].end };
            let p = s.pieces[i];
            if pos == start {
                t = t.max(p.ready.max(drained + p.refill));
            }
            let to = p.end.min(stop);
            let a = t;
            t += g1_cycles(to - pos);
            plan.segs.push((a, t, pos - *at, to - *at));
            if to == p.end {
                drained = t;
            }
            pos = to;
        }
        plan
    }

    /// Up to `max` bytes of the data by DMA, its last byte moved at cycle `now`; the command
    /// completes when all is taken.
    pub fn dma_take(&mut self, max: usize, now: u64) -> Vec<u8> {
        self.now = now;
        let Phase::DataIn { buf, at, stream, .. } = &mut self.phase else { return Vec::new() };
        let n = max.min(buf.len() - *at);
        let out = buf[*at..*at + n].to_vec();
        *at += n;
        let left = buf.len() - *at;
        self.bc = left as u16;
        if let Some(s) = stream.as_mut() {
            if s.pieces.iter().any(|p| p.end == *at) {
                s.drained = now;
            }
        }
        if left == 0 {
            let after = stream.as_ref().map_or(0, |s| s.done_dma);
            self.bc_host = 0;
            self.finish(after);
        }
        out
    }

    fn note(&mut self, what: String) {
        if self.events.len() < 4096 {
            self.events.push((self.now, what));
        }
    }

    fn complete(&mut self) {
        if let Some(t) = self.started.take() {
            self.stats.busy += self.now.saturating_sub(t);
        }
        self.note("complete".into());
        self.phase = Phase::Idle;
        self.status = DRDY | DSC;
        self.ireason = 3;
        self.intrq = true;
    }

    fn answer(&mut self, a: Answer) {
        match a {
            Answer::Done => self.complete(),
            Answer::Data(buf) if buf.is_empty() => self.complete(),
            Answer::Data(buf) => {
                let len = buf.len();
                self.note(format!("data {len} bytes, features {:02x}, limit {:#x}", self.features, self.bc_host));
                self.phase = Phase::DataIn { buf, at: 0, end: 0, stream: None };
                self.transfer();
            }
            Answer::Read { .. } => unreachable!("a read becomes a stream when it is sent"),
            Answer::Stream(buf, stream) => {
                self.note(format!("read data {} bytes in {} pieces, features {:02x}, limit {:#x}", buf.len(), stream.pieces.len(), self.features, self.bc_host));
                self.phase = Phase::DataIn { buf, at: 0, end: 0, stream: Some(stream) };
                self.transfer();
            }
            Answer::Offer => self.transfer(),
            Answer::Pio(buf) => {
                self.bc = buf.len() as u16;
                self.phase = Phase::DataIn { end: buf.len(), buf, at: 0, stream: None };
                self.status = DRDY | DSC | DRQ;
                self.ireason = 2;
                self.intrq = true;
            }
            Answer::Abort => {
                self.note("abort".into());
                self.error = self.sense.0 << 4 | 0x04;
                self.phase = Phase::Idle;
                self.status = DSC | CHECK;
                self.ireason = 3;
                self.intrq = true;
            }
            Answer::Fail { key, asc } => {
                self.note(format!("fail {key:x}/{asc:02x}"));
                self.sense = (key, asc);
                self.error = key << 4;
                self.phase = Phase::Idle;
                self.status = DSC | CHECK;
                self.ireason = 3;
                self.intrq = true;
            }
            Answer::Receive { start, len } => {
                self.phase = Phase::DataOut { start, got: Vec::new(), len };
                self.bc = len as u16;
                self.status = DRDY | DSC | DRQ;
                self.ireason = 0;
                self.intrq = true;
            }
        }
    }

    /// What a packet asks for, and, for a read, its first frame address and sector count (for its time).
    fn packet(&mut self, p: &[u8]) -> (Option<(u32, u32)>, Answer) {
        const ILLEGAL: u8 = 5;
        let alloc = |n: usize, v: Vec<u8>| v.into_iter().take(n).collect::<Vec<u8>>();
        let Some(disc) = &self.disc else {
            return match p[0] {
                0x13 => (None, Answer::Data(alloc(p[4] as usize, self.sense_block()))),
                _ => (None, Answer::Fail { key: 2, asc: 0x3A }),
            };
        };
        // A command other than REQ_ERROR clears the sense data (SPI 8.2, REQ_ERROR; the GDemu
        // returns key 0 after a success that followed a failure, `gd_time`). The error
        // register keeps its value until a command fails.
        if p[0] != 0x13 {
            self.sense = (0, 0);
        }
        match p[0] {
            0x00 => (None, Answer::Done),
            // CD_SEEK (SPI 8.2): to a FAD (parameter type 1) or MSF (2), then PAUSE there;
            // stop (3), to STANDBY at the home position, FAD 150; pause (4), where it is. As the
            // GDemu does them (`gd_time` spin: done at once, REQ_STAT after stop `02 .. 00 00
            // 96`). The seek's time on a real drive is not measured: here none, in every
            // profile.
            0x21 => {
                let at = match p[1] & 7 {
                    1 => Some(u32::from_be_bytes([0, p[2], p[3], p[4]])),
                    2 => Some((p[2] as u32 * 60 + p[3] as u32) * 75 + p[4] as u32),
                    3 => {
                        self.state = state::STANDBY;
                        self.pos = 150;
                        None
                    }
                    4 => {
                        self.state = state::PAUSE;
                        None
                    }
                    _ => return (None, Answer::Fail { key: ILLEGAL, asc: 0x24 }),
                };
                if let Some(f) = at {
                    if f < 150 || f >= disc.leadout.max(disc.tracks.iter().map(|t| t.fad + t.sectors()).max().unwrap_or(0)) {
                        return (None, Answer::Fail { key: ILLEGAL, asc: 0x21 });
                    }
                    self.state = state::PAUSE;
                    self.pos = f;
                }
                (None, Answer::Done)
            }
            // GET_SCD, subcode Q (data format 1), as the GDemu answers it (`gd_time` spin):
            // reserved, audio status 15h (none), length 14, then Q for the head's position:
            // control/ADR, track, index 1, the FAD within the track, 0, the FAD. 25 ms after
            // the packet there (24.97 ms), in every profile. Other formats are not measured:
            // refused.
            0x40 if p[1] & 0xF == 1 => {
                let t = disc.track_of(self.pos).or(disc.tracks.first());
                let (ca, num, start) = t.map_or((0, 0, 0), |t| (t.ctrl_adr, t.number, t.fad));
                let e = self.pos.saturating_sub(start).to_be_bytes();
                let f = self.pos.to_be_bytes();
                let v = vec![0, 0x15, 0, 14, ca, num, 1, e[1], e[2], e[3], 0, f[1], f[2], f[3]];
                self.answer_after = Some(SCD_CYCLES);
                (None, Answer::Data(alloc((p[3] as usize) << 8 | p[4] as usize, v)))
            }
            // REQ_STAT
            0x10 => {
                let t = disc.track_of(self.pos).or(disc.tracks.first());
                let (ca, num) = t.map_or((0, 0), |t| (t.ctrl_adr, t.number));
                let f = self.pos.to_be_bytes();
                let v = vec![self.state, disc.kind << 4 | 0x0F, ca, num, 1, f[1], f[2], f[3], 0, 0];
                (None, Answer::Data(v.into_iter().skip(p[2] as usize).take(p[4] as usize).collect()))
            }
            // REQ_MODE
            0x11 => (None, Answer::Data(self.mode.iter().skip(p[2] as usize).take(p[4] as usize).copied().collect())),
            // SET_MODE
            0x12 => (None, Answer::Receive { start: p[2] as usize, len: p[4] as usize }),
            // REQ_ERROR
            0x13 => (None, Answer::Data(alloc(p[4] as usize, self.sense_block()))),
            // GET_TOC
            0x14 => (None, Answer::Data(alloc((p[3] as usize) << 8 | p[4] as usize, disc.toc(p[1] & 1 != 0)))),
            // REQ_SES
            0x15 => {
                let s = p[2] as usize;
                let v = if s == 0 {
                    let l = disc.leadout.to_be_bytes();
                    vec![self.state, 0, disc.sessions.len() as u8, l[1], l[2], l[3]]
                } else if let Some(t) = disc.sessions.get(s - 1).and_then(|&n| disc.tracks.iter().find(|t| t.number == n)) {
                    let f = t.fad.to_be_bytes();
                    vec![self.state, 0, t.number, f[1], f[2], f[3]]
                } else {
                    return (None, Answer::Fail { key: ILLEGAL, asc: 0x24 });
                };
                (None, Answer::Data(alloc(p[4] as usize, v)))
            }
            // The boot ROM's security commands, as GDemu answers them (`gd_probe` SECURITY):
            // 0x70 succeeds with no data; 0x71 sends 800 bytes, `10 01` then 0xFF, whatever length
            // the packet gives (the boot ROM's gives none: `gd_probe` SECURITY sends it as is). A real
            // drive's answers are not measured.
            0x70 => (None, Answer::Done),
            0x71 => {
                let mut v = vec![0xFF; 800];
                v[..2].copy_from_slice(&[0x10, 0x01]);
                (None, Answer::Data(v))
            }
            // CD_READ
            0x30 => {
                let start = if p[1] & 1 != 0 {
                    (p[2] as u32 * 60 + p[3] as u32) * 75 + p[4] as u32
                } else {
                    u32::from_be_bytes([0, p[2], p[3], p[4]])
                };
                let count = u32::from_be_bytes([0, p[8], p[9], p[10]]);
                let select = p[1] >> 4;
                let mut out = Vec::new();
                let mut lens = Vec::with_capacity(count as usize);
                for fad in start..start + count {
                    let before = out.len();
                    let Some(s) = disc.sector(fad) else {
                        return (None, Answer::Fail { key: ILLEGAL, asc: 0x21 });
                    };
                    if select == 0xF {
                        out.extend_from_slice(s);
                        lens.push(SECTOR);
                        continue;
                    }
                    let mode2 = s[15] == 2;
                    if select & 8 != 0 {
                        out.extend_from_slice(&s[12..16]);
                    }
                    if select & 4 != 0 && mode2 {
                        out.extend_from_slice(&s[16..24]);
                    }
                    if select & 2 != 0 {
                        let form2 = mode2 && s[18] & 0x20 != 0;
                        let (o, n) = if !mode2 { (16, 2048) } else if form2 { (24, 2324) } else { (24, 2048) };
                        out.extend_from_slice(&s[o..o + n]);
                    }
                    lens.push(out.len() - before);
                }
                self.state = state::PAUSE;
                self.pos = start + count;
                (Some((start, count)), Answer::Read { buf: out, lens })
            }
            c => {
                self.unknown.push(c);
                (None, Answer::Fail { key: ILLEGAL, asc: 0x20 })
            }
        }
    }

    fn sense_block(&self) -> Vec<u8> {
        vec![0xF0, 0, self.sense.0, 0, 0, 0, 0, 0, self.sense.1, 0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `hil/hw/gd_ata.txt`: the identify commands and NOP, as the console's drive answers
    /// them with the slave selected and with the master.
    #[test]
    fn ata_commands_as_measured() {
        let mut g = Gdrom::new(Some(disc()));
        let regs = |g: &mut Gdrom| (g.read(ALT) as u8, g.read(IREASON) as u8, g.read(BCL) | g.read(BCH) << 8, g.read(ERROR) as u8, g.irq());
        let clock = std::cell::Cell::new(0u64);
        let command = |g: &mut Gdrom, dsel: u16, c: u16| {
            let mut now = clock.get();
            g.write(DSEL, dsel, now);
            for r in [IREASON, SECNUM, BCL, BCH] {
                g.write(r, 0, now);
            }
            g.write(STATUS, c, now);
            assert_eq!((g.read(ALT), g.irq()), (0x80, c == 0xEC));
            now += 10_000;
            g.advance(now);
            assert_eq!(g.read(DSEL), dsel);
            clock.set(now);
        };
        for dsel in [0xF0, 0xB0, 0xA0] {
            // IDENTIFY DEVICE: aborted.
            command(&mut g, dsel, 0xEC);
            assert_eq!(regs(&mut g), (0x11, 3, 0, 0x04, true));
            assert_eq!(g.read(STATUS), 0x11);
            assert!(!g.irq());
            // IDENTIFY PACKET DEVICE: 80 bytes, then complete (and ready again).
            command(&mut g, dsel, 0xA1);
            assert_eq!(regs(&mut g), (0x58, 2, 0x50, 0x04, true));
            assert_eq!(g.read(STATUS), 0x58);
            let words: Vec<u16> = (0..40).map(|_| g.read(DATA)).collect();
            assert_eq!(words[..2], [0x2020, 0x0020]);
            assert_eq!(words[8..10], [0x4553, 0x2020]);
            assert_eq!(words[16..22], [0x4443, 0x522d, 0x4d4f, 0x4420, 0x4952, 0x4556]);
            assert_eq!(words[24..26], [0x2e36, 0x3234]);
            assert_eq!(words[32..], [0; 8]);
            assert_eq!(regs(&mut g), (0x50, 3, 0, 0x04, true));
            g.read(STATUS);
            // NOP: CHECK with the drive still ready.
            g.write(DSEL, dsel, clock.get());
            g.write(STATUS, 0x00, clock.get());
            assert_eq!(regs(&mut g), (0x51, 3, 0, 0x04, true));
            g.read(STATUS);
        }
        assert!(g.unknown.is_empty());
    }

    /// The HIL console's disc layout (`hil/tests/gd_dump`), with made-up sector contents.
    fn disc() -> Disc {
        let track = |number, fad: u32| {
            let mut data = vec![0u8; 302 * SECTOR];
            for i in 0..302u32 {
                let s = &mut data[i as usize * SECTOR..][..SECTOR];
                let f = fad + i;
                let bcd = |v: u32| (v / 10 * 16 + v % 10) as u8;
                s[12..16].copy_from_slice(&[bcd(f / 75 / 60), bcd(f / 75 % 60), bcd(f % 75), 2]);
            }
            Track { number, ctrl_adr: 0x41, fad, data }
        };
        Disc { kind: 2, sessions: vec![1, 2], tracks: vec![track(1, 150), track(2, 11852)], leadout: 12154 }
    }

    /// Send a packet and run it to the end, reading all data: (final status, data).
    fn run(g: &mut Gdrom, pkt: [u8; 12], limit: u16) -> (u8, Vec<u8>, Vec<(u8, u8, bool)>) {
        let mut now = g.now;
        let mut trace = Vec::new();
        g.write(BCL, limit & 0xFF, now);
        g.write(BCH, limit >> 8, now);
        g.write(STATUS, 0xA0, now);
        trace.push((g.read(ALT) as u8, g.read(IREASON) as u8, g.irq()));
        for i in 0..6 {
            g.write(DATA, u16::from_le_bytes([pkt[2 * i], pkt[2 * i + 1]]), now);
        }
        trace.push((g.read(ALT) as u8, g.read(IREASON) as u8, g.irq()));
        let mut data = Vec::new();
        loop {
            now = g.next_event().unwrap_or(now);
            g.advance(now);
            let a = g.read(ALT) as u8;
            trace.push((a, g.read(IREASON) as u8, g.irq()));
            if a & BSY != 0 && g.next_event().is_some() {
                continue;
            }
            if a & DRQ == 0 {
                break;
            }
            let n = g.read(BCL) | g.read(BCH) << 8;
            for _ in 0..n / 2 {
                data.extend(g.read(DATA).to_le_bytes());
            }
        }
        (g.read(STATUS) as u8, data, trace)
    }

    fn pkt(b: &[u8]) -> [u8; 12] {
        let mut p = [0; 12];
        p[..b.len()].copy_from_slice(b);
        p
    }

    #[test]
    fn answers_as_the_console_did() {
        let mut g = Gdrom::new(Some(disc()));
        assert_eq!(g.read(SECNUM), 0x22);
        let (st, d, trace) = run(&mut g, pkt(&[0x10, 0, 0, 0, 10]), 10);
        assert_eq!(trace[0], (0x58, 1, false), "packet DRQ, no interrupt");
        assert_eq!(trace[1].0, 0x80, "busy after the packet");
        assert_eq!(trace[2], (0x58, 2, true), "data, with an interrupt");
        assert_eq!(*trace.last().unwrap(), (0x50, 3, true), "complete, with an interrupt");
        assert_eq!((st, d), (0x50, vec![0x02, 0x2f, 0x41, 0x01, 0x01, 0x00, 0x00, 0x96, 0x00, 0x00]));
        assert!(!g.irq(), "reading the status clears it");

        let (_, d, _) = run(&mut g, pkt(&[0x11, 0, 0, 0, 32]), 32);
        assert_eq!(&d[..10], &[0, 0, 0, 0, 0, 0xb4, 0x19, 0, 0, 8]);
        let (_, toc, _) = run(&mut g, pkt(&[0x14, 0, 0, 0x01, 0x98]), 408);
        assert_eq!(&toc[..8], &[0x41, 0, 0, 0x96, 0x41, 0, 0x2e, 0x4c]);
        assert!(toc[8..396].iter().all(|&b| b == 0xFF));
        assert_eq!(&toc[396..], &[0x41, 1, 0, 0, 0x41, 2, 0, 0, 0x41, 0, 0x2f, 0x7a]);
        let (_, hi, _) = run(&mut g, pkt(&[0x14, 1, 0, 0x01, 0x98]), 408);
        assert_eq!(hi, toc);
        for (s, want) in [(0, [2, 0, 2, 0, 0x2f, 0x7a]), (1, [2, 0, 1, 0, 0, 0x96]), (2, [2, 0, 2, 0, 0x2e, 0x4c])] {
            assert_eq!(run(&mut g, pkt(&[0x15, 0, s, 0, 6]), 6).1, want, "session {s}");
        }
        assert_eq!(run(&mut g, pkt(&[0x15, 0, 3, 0, 6]), 6).0, 0x11);

        // Headers only (data select 8), and a read between the sessions.
        let (st, d, _) = run(&mut g, pkt(&[0x30, 0x86, 0, 0x2e, 0x4c, 0, 0, 0, 0, 0, 1]), 0x800);
        assert_eq!((st, d), (0x50, vec![0x02, 0x38, 0x02, 0x02]));
        assert_eq!(g.read(SECNUM), 0x21, "paused after a read");
        assert_eq!(g.read(BCL) | g.read(BCH) << 8, 0x800, "the host's limit again");
        assert_eq!(run(&mut g, pkt(&[0x30, 0x86, 0, 0, 0x96, 0, 0, 0, 0, 0, 1]), 0x800).1, vec![0, 2, 0, 2]);
        let (st, d, _) = run(&mut g, pkt(&[0x30, 0x86, 0, 2, 0, 0, 0, 0, 0, 0, 1]), 0x800);
        assert_eq!((st, d.len()), (0x11, 0));
        assert_eq!(g.read(ERROR), 0x50);
        let (st, d, trace) = run(&mut g, pkt(&[0x13, 0, 0, 0, 10]), 10);
        assert_eq!(trace[0].0, 0x18, "DRDY stays clear after an error");
        assert_eq!((st, d), (0x50, vec![0xf0, 0, 5, 0, 0, 0, 0, 0, 0x21, 0]));
        assert_eq!(g.read(ERROR), 0x50, "the error register keeps the key");
        let (_, d, _) = run(&mut g, pkt(&[0x30, 0x86, 0, 0x2e, 0x4d, 0, 0, 0, 0, 0, 2]), 0x1000);
        assert_eq!(d, vec![0x02, 0x38, 0x03, 0x02, 0x02, 0x38, 0x04, 0x02]);
        let (_, d, _) = run(&mut g, pkt(&[0x10, 0, 0, 0, 10]), 10);
        assert_eq!(d, vec![0x01, 0x2f, 0x41, 0x02, 0x01, 0x00, 0x2e, 0x4f, 0x00, 0x00]);
    }

    // The GD-M model's speeds and first reads below were computed by the reference script,
    // `refs/gdrom-model/gdrom_drive.py` (`GDROMDrive(profile).block_speed`, `.read_time_ms`),
    // not derived here. Its readahead is not followed (see `Gdm::read`), so the sequences of
    // reads are worked by hand from the firmware listing (`notes.md` §3.3) and the `hw` seek.

    const KATANA: Gdm = Gdm::new(Speed::Katana);
    const UNLIMITED: Gdm = Gdm::new(Speed::Unlimited);
    const HW: Gdm = Gdm::new(Speed::Hw);

    const LBAS: [u32; 12] = [0, 1000, 44849, 44850, 44851, 45000, 100000, 250000, 300000, 400000, 549000, 549511];

    #[test]
    fn gdm_block_speed_as_the_script() {
        let katana = [(300, 614), (300, 614), (300, 614), (540, 1105), (540, 1105), (540, 1105), (590, 1208),
            (726, 1486), (771, 1579), (862, 1765), (998, 2043), (998, 2043)];
        let hw = [(300, 614), (300, 614), (300, 614), (450, 921), (450, 921), (450, 921), (499, 1021),
            (633, 1296), (678, 1388), (767, 1570), (900, 1843), (900, 1843)];
        for (i, &lba) in LBAS.iter().enumerate() {
            assert_eq!(KATANA.block_speed(lba), katana[i], "katana at {lba}");
            assert_eq!(HW.block_speed(lba), hw[i], "hw at {lba}");
            assert_eq!(UNLIMITED.block_speed(lba), (1799, 3686), "unlimited at {lba}");
        }
    }

    /// The script's `hw` curve rounds a float; the integer form here agrees at every LBA of
    /// the high-density area (checked against the script over all of them; here a sweep).
    #[test]
    fn gdm_hw_rounding_is_exact() {
        let span = (GDM_LAST_LBA - GDM_HD_LBA) as f64;
        for lba in (GDM_HD_LBA..=GDM_LAST_LBA).step_by(7) {
            let f = (450.0 + (lba - GDM_HD_LBA) as f64 / span * 450.0).round() as u32;
            assert_eq!(HW.block_speed(lba).0, f, "lba {lba}");
        }
    }

    /// One read on a fresh drive: (lba, nlb, katana, unlimited, hw) ms. A first read has no
    /// readahead or seek, and the second part of a split read starts where the first ended,
    /// so the script's numbers hold whatever its readahead does.
    #[test]
    fn gdm_fresh_reads_as_the_script() {
        let cases = [
            (0, 1, 3, 0, 3), (0, 16, 53, 8, 53), (0, 512, 1707, 284, 1707), (44700, 512, 1170, 284, 1304),
            (44849, 2, 4, 0, 5), (44850, 1, 1, 0, 2), (44850, 512, 948, 284, 1138), (45000, 32, 59, 17, 71),
            (150000, 64, 100, 35, 117), (300000, 100, 129, 55, 147), (540000, 512, 517, 284, 574),
            (549511, 1, 1, 0, 1), (0, 4000, 10000, 2222, 10000), (44000, 10000, 10000, 5555, 10000),
        ];
        for (lba, nlb, k, u, h) in cases {
            for (m, want) in [(KATANA, k), (UNLIMITED, u), (HW, h)] {
                assert_eq!(m.read(&mut Head::default(), lba, nlb).ms, want, "{:?} {lba}+{nlb}", m.speed);
            }
        }
        // Split at the density boundary: 150 single-density sectors, then 362 high-density.
        assert_eq!(KATANA.read(&mut Head::default(), 44700, 512).parts, 2);
    }

    /// The same drive reading on, worked by hand. Transfer is `nlb * 2048 / BytesPerMilli`
    /// (614 single-density; `block_speed` for the rest). Readahead, only for a part starting
    /// in `(last, last + 45]` (`last` the last part's start): `(start - end of last read) *
    /// bpm >> 11`, 0 if negative. `hw` seeks `15 + 407.031 * sqrt(d / 549511)` ms (rounded,
    /// `d` from the end of the last read) unless the part starts there or in the window.
    #[test]
    fn gdm_read_sequences() {
        const READS: [(u32, u32); 11] = [(1000, 16), (1016, 16), (1040, 8), (1100, 8), (1102, 4), (1000, 4),
            (44800, 100), (100000, 16), (110016, 16), (549000, 16), (0, 16)];
        let run = |m: Gdm| {
            let mut head = Head::default();
            READS.iter().map(|&(l, n)| m.read(&mut head, l, n).ms).collect::<Vec<_>>()
        };
        // Katana (no seek cost):
        //  1000+16  first read: 32768/614 = 53
        //  1016+16  sequential, in (1000, 1045]: delta 1016-1016 = 0; 53
        //  1040+8   in (1016, 1061]: delta 1040-1032 = 8, 8*614 >> 11 = 2; 16384/614 = 26; 28
        //  1100+8   outside (1040, 1085]: 26
        //  1102+4   in (1100, 1145], before the end 1108: delta -6, 0; 8192/614 = 13
        //  1000+4   back, outside the window: 13
        //  44800+100  50 SD sectors 102400/614 = 166, 50 HD at bpm 1105: 102400/1105 = 92; 258
        //  100000+16  bpm 1208: 32768/1208 = 27
        //  110016+16  a 10,000-sector jump; speed 540 + 65166*460/506186 = 599, bpm 1226: 26
        //  549000+16  bpm 2043: 16
        //  0+16     the whole disc back: 53
        assert_eq!(run(KATANA), [53, 53, 28, 26, 13, 13, 258, 27, 26, 16, 53]);
        // Hw, the same transfers in the single-density area; seeks, d -> ms:
        //  1100+8   d 1100-1048 = 52 -> 19; + 26 = 45
        //  1000+4   d 1106-1000 = 106 -> 21; + 13 = 34
        //  44800+100  d 44800-1004 = 43796 -> 130; 166 + 102400/921 = 111 (the second part
        //           starts where the first ended: no seek); 407
        //  100000+16  d 55100 -> 144; bpm 1021: 32; 176
        //  110016+16  d 10000 -> 70; speed 450 + round(65166*450/504661) = 508, bpm 1040: 31; 101
        //  549000+16  d 438968 -> 379; bpm 1843: 17; 396
        //  0+16     d 549016 -> 422; 53; 475
        assert_eq!(run(HW), [53, 53, 28, 45, 13, 34, 407, 176, 101, 396, 475]);
        // Without readahead, the in-window hop is the transfer alone.
        assert_eq!(run(Gdm { readahead: false, ..KATANA })[2], 26);
        // The firmware's surcharge, here 7 ms for a jump of 100 or more from the last part's
        // start: 1000 (102 from 1102), 44800, 100000, 110016, 549000 and 0 pay it; 44850,
        // the split's second part, is 50 from 44800 and does not.
        let surcharge = Gdm { seek: Seek::Surcharge { threshold: 100, penalty_ms: 7 }, ..KATANA };
        assert_eq!(run(surcharge), [53, 53, 28, 26, 13, 20, 265, 34, 33, 23, 60]);

        // Unlimited (bpm 3686, one sector 2048/3686 = 0 ms): 0+1, then 45+1, in (0, 45]:
        // delta 45-1 = 44, 44*3686 >> 11 = 79 > 44, stalled; then 200+1, outside: 0.
        let mut head = Head::default();
        let t: Vec<_> = [(0, 1), (45, 1), (200, 1)].iter().map(|&(l, n)| UNLIMITED.read(&mut head, l, n)).map(|t| (t.ms, t.stalled)).collect();
        assert_eq!(t, [(0, false), (79, true), (0, false)]);
    }

    /// The `hw` seek against its calibration: 250 ms at a third of the stroke, 422 at all of
    /// it, 16 for one sector (the 15 ms settle and a little).
    #[test]
    fn gdm_hw_seek_curve() {
        assert_eq!(HW_SEEK_FULL_US, 407_031);
        assert_eq!(stroke_seek_ms(GDM_LAST_LBA / 3), 250);
        assert_eq!(stroke_seek_ms(GDM_LAST_LBA), 422);
        assert_eq!(stroke_seek_ms(1), 16);
        assert_eq!(stroke_seek_ms(10_000), 70);
    }

    /// Send a packet at the drive's present cycle, then take its data by PIO as soon as it
    /// is offered: cycles from the packet to the first data, and to completion.
    fn pio_run(g: &mut Gdrom, p: [u8; 12]) -> (u64, u64) {
        let t0 = g.now;
        g.write(BCL, 0, t0);
        g.write(BCH, 0x80, t0);
        g.write(STATUS, 0xA0, t0);
        for i in 0..6 {
            g.write(DATA, u16::from_le_bytes([p[2 * i], p[2 * i + 1]]), t0);
        }
        let mut first = None;
        loop {
            let alt = g.read(ALT) as u8;
            if alt & BSY != 0 {
                let t = g.next_event().expect("busy with nothing to come");
                g.advance(t);
            } else if alt & DRQ != 0 {
                first.get_or_insert(g.now - t0);
                for _ in 0..(g.read(BCL) | g.read(BCH) << 8) / 2 {
                    g.read(DATA);
                }
            } else {
                break;
            }
        }
        assert_eq!(g.read(STATUS), 0x50);
        (first.unwrap_or(g.now - t0), g.now - t0)
    }

    fn read_pkt(fad: u32, n: u8) -> [u8; 12] {
        pkt(&[0x30, 0x20, 0, (fad >> 8) as u8, fad as u8, 0, 0, 0, 0, 0, n])
    }

    /// Through the drive: a CD_READ's frame address is LBA + 150, and the model's
    /// milliseconds become CPU cycles at 199.5 MHz, each sector the host's as the model has
    /// read it.
    #[test]
    fn gdm_read_times() {
        let mut g = Gdrom::new(Some(disc()));
        g.profile = Profile::named("katana").unwrap();
        // 3 ms for LBA 0+1 (2048/614); then 11702+2, far outside the window: 4096/614 = 6,
        // the first sector at half of it.
        assert_eq!(pio_run(&mut g, read_pkt(150, 1)), (3 * 199_500, 3 * 199_500));
        assert_eq!(pio_run(&mut g, read_pkt(11852, 2)), (3 * 199_500, 6 * 199_500));
        assert_eq!(pio_run(&mut g, pkt(&[0x10, 0, 0, 0, 10])).0, COMMAND_CYCLES);
        assert!(Profile::NAMES.iter().all(|n| Profile::named(n).is_some()));
    }

    /// The GDemu's pieces (`gd_time` size, on the console): four sectors a DRQ whatever the
    /// limit, the first after GDEMU_FIRST, the next when the drive has it, completion at the
    /// last word; a read continuing the last one sooner.
    #[test]
    fn gdemu_stream() {
        let mut g = Gdrom::new(Some(disc()));
        assert_eq!(g.profile, Profile::Gdemu);
        assert_eq!(pio_run(&mut g, read_pkt(150, 1)), (133_000, 133_000));
        // Continues the read before: a sector sooner.
        assert_eq!(pio_run(&mut g, read_pkt(151, 4)).0, 322_100 - 62_700);
        // Eight sectors from elsewhere: the second piece by the drive's pace (the host
        // having taken the first at once), the last 43,500 sooner.
        let p1 = 408_900 + 4 * 65_000 - 43_500;
        assert_eq!(pio_run(&mut g, read_pkt(11852, 8)), (408_900, p1));
        assert_eq!(pio_run(&mut g, pkt(&[0x10, 0, 0, 0, 10])).0, 4_000);
        assert_eq!(g.head, Head::default(), "GDemu does not move the model's head");
    }

    /// A G1 DMA of 16 sectors from the GDemu, started when the data are offered: each piece
    /// moved at 15.92 cycles a byte once the drive has it (867,832 cycles; the console's
    /// GDemu took 872,600).
    #[test]
    fn gdemu_dma_plan() {
        let mut g = Gdrom::new(Some(disc()));
        g.write(ERROR, 1, 0);
        g.write(STATUS, 0xA0, 0);
        let p = read_pkt(11852, 16);
        for i in 0..6 {
            g.write(DATA, u16::from_le_bytes([p[2 * i], p[2 * i + 1]]), 0);
        }
        let r0 = g.next_event().unwrap();
        g.advance(r0);
        assert!(g.dma_ready());
        let plan = g.dma_plan(r0, 32768);
        assert_eq!(plan.end() - r0, 867_832);
        assert_eq!(plan.moved(r0 + 150 + 32_700), 2048);
        assert_eq!(plan.moved(r0 + 200_000), 8192, "waits for the second piece");
        let data = g.dma_take(32768, plan.end());
        assert_eq!(data.len(), 32768);
        assert_eq!(g.read(ALT) as u8, BSY, "busy until completion");
        g.advance(g.next_event().unwrap());
        assert_eq!(g.read(STATUS), 0x50);
    }

    /// A `.gdi` (a quoted name with a space among them) is read as a GD-ROM: the
    /// low-density tracks in area 0's TOC, the high-density ones in area 1's, two sessions.
    #[test]
    fn gdi_areas() {
        let dir = std::env::temp_dir().join(format!("accucast-gdi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, n) in [("track1.bin", 300), ("track 2.raw", 75), ("track3.bin", 1000)] {
            std::fs::write(dir.join(name), vec![0u8; n * SECTOR]).unwrap();
        }
        std::fs::write(dir.join("t.gdi"), "3\n1 0 4 2352 track1.bin 0\n2 450 0 2352 \"track 2.raw\" 0\n3 45000 4 2352 track3.bin 0\n").unwrap();
        let d = Disc::load(&dir.join("t.gdi")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((d.kind, d.sessions.clone(), d.leadout), (GDROM, vec![1, 3], HD_FAD + 1000));
        let lo = d.toc(false);
        assert_eq!(&lo[0..8], &[0x41, 0, 0, 150, 0x01, 0, 0x02, 0x58]);
        assert_eq!(&lo[396..408], &[0x41, 1, 0, 0, 0x01, 2, 0, 0, 0x01, 0, 0x02, 0xA3]);
        let hi = d.toc(true);
        assert_eq!(&hi[8..12], &[0x41, 0, 0xB0, 0x5E]);
        assert_eq!(&hi[0..4], &[0xFF; 4]);
        let end = (HD_FAD + 1000).to_be_bytes();
        assert_eq!(&hi[396..408], &[0x41, 3, 0, 0, 0x41, 3, 0, 0, 0x41, end[1], end[2], end[3]]);
    }
}
