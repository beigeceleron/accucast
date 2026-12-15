//! The Visual Memory unit (VMU) as a Maple device in a controller's slot:
//! memory card, LCD and clock (functions `0x0E000000`).
//!
//! What it answers, as the HIL console's VMU did (`hil/hw/maple_info_vmu.txt`,
//! `hil/hw/maple_time_vmu.txt`; KOS kernel/arch/dreamcast/hardware/maple/vmu.c is the
//! client):
//! - `DEVINFO`: the device record. Functions `0x0E000000`; the three function words in
//!   descending function order: clock `0x403F7E7E` (KOS checks it to tell an official
//!   VMU), LCD `0x00100500`, memory card `0x00410F00`. Then area `0x02`, direction 0,
//!   "Visual Memory", the licence text, and standby/maximum power 12.4/13 mA.
//!   `ALLINFO` adds its 80-byte version string ([`Vmu::VERSION`]).
//! - Memory card (`0x02000000`). The location word is partition in bits 7:0,
//!   phase in 15:8, and the block number in bits 23:16 (high byte) and 31:24 (low).
//!   - `BREAD` (11): `DATATRF` with function, location and the 512 bytes.
//!   - `BWRITE` (12): phase n (0-3) writes bytes 128 n to 128 n + 127 of the block; `OK`.
//!   - `BSYNC` (13): `OK`.
//!   - `GETMINFO` (10): the media layout, as the console's VMU gave it: 256 blocks; root
//!     255, FAT 254 (1 block), directory 253 (13 blocks), volume icon 4, 200 user blocks,
//!     save area from block 200 (31 blocks), and 0x80 in the last half-word.
//!   - A block outside the card: `FILEERR` (-5) with one data word, `0x04000000`.
//! - LCD (`0x04000000`): `GETMINFO` gives `0x02101F2F` (48x32 dots, less one each);
//!   `BWRITE` stores the 48x32 1-bit image (192 bytes) in [`Card::lcd`]; `OK`.
//! - Clock (`0x08000000`):
//!   - `GETCOND`: the buttons, one active-low byte; none are ever pressed here.
//!   - `BREAD`: the date and time (`vmu_datetime_t`: 16-bit year, month, day,
//!     hour, minute, second, weekday with 0 = Monday). It is the host's UTC clock
//!     plus whatever offset a `BWRITE` set. (The console's VMU, never set, counted
//!     from 1998-11-27.)
//!   - `SETCOND` (the beeper): its word is kept ([`Card::beep`]); `OK`. No sound is made:
//!     a host can show whether it is on ([`Screen::beeping`]).
//! - Errors: a frame too short for its command (`GETCOND` without the function word,
//!   `BREAD` without the location) gets `AGAIN` (-4); a command the VMU knows for a
//!   function that lacks it, or a function it does not have, `BADFUNC` (-2); a command
//!   it does not know, `BADCMD` (-3), whatever the length.
//! - Timing ([`Vmu::reply_time`]): slower than the controller, and by answer: text
//!   (`DEVINFO`, `ALLINFO`) comes at 11.23k cycles a word, block data at 8.8k, each after
//!   its own lead-in. NOT MEASURED: `BWRITE` and `BSYNC` on the card, `SETCOND`
//!   (taken as the LCD write's time), and the timeout below which a reply is lost
//!   (taken as its first word's arrival; 4000 and 16000 cycles lost it).
//! - Not modelled: the words that make up a short last group of 8 (the console's VMU
//!   left stale words of earlier replies there, not the header).
//!
//! The flash contents live in a shared [`Card`], so the host can load a saved
//! image before the run and keep the card afterwards. [`Card::formatted`] is a
//! blank card with the standard file system.

use super::{MapleDevice, ReplyTime};
use std::cell::RefCell;
use std::rc::Rc;

pub const FUNC_MEMCARD: u32 = 0x0200_0000;
pub const FUNC_LCD: u32 = 0x0400_0000;
pub const FUNC_CLOCK: u32 = 0x0800_0000;
pub const FUNCTIONS: u32 = FUNC_MEMCARD | FUNC_LCD | FUNC_CLOCK;
pub const BLOCK: usize = 512;
pub const BLOCKS: usize = 256;
pub const SIZE: usize = BLOCK * BLOCKS;

/// The card's contents and the things a host may want to see.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Card {
    /// 128 KB of flash, block 0 first.
    #[serde(with = "crate::state::bytes")]
    pub flash: Vec<u8>,
    /// The LCD image as last written: 48x32, 1 bit per pixel, 6 bytes a row.
    #[serde(with = "crate::state::arr")]
    pub lcd: [u8; 192],
    /// Set by every flash write; the host clears it after saving.
    pub dirty: bool,
    /// Seconds added to the host clock (set by a clock `BWRITE`).
    pub clock_offset: i64,
    /// The beeper's word as last set (a clock `SETCOND`): two square waves, a byte each
    /// for the first's period and where in it the level changes, then the second's, from
    /// the low byte (KOS `vmu_beep_waveform`; Shinobi's `pdTmrAlarm`). All zero is off.
    pub beep: u32,
}

/// What a VMU shows and whether it sounds, for a host's window: read, never written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    /// [`Card::lcd`]: the bytes of the last LCD `BWRITE` in the order they were sent, six
    /// a row of 48 dots, 32 rows.
    pub lcd: [u8; 192],
    /// [`Card::beep`].
    pub beep: u32,
}

impl Screen {
    pub const WIDTH: usize = 48;
    pub const HEIGHT: usize = 32;

    /// The dot in column `x` of row `y` as sent: the first byte's top bit is column 0 of
    /// row 0. (A VMU in a controller's slot is upside down, so a program sends its
    /// picture turned half round: Shinobi's `pdLcdGetDirection`.)
    pub fn dot(&self, x: usize, y: usize) -> bool {
        self.lcd[y * 6 + x / 8] & 0x80 >> (x % 8) != 0
    }

    /// Whether the beeper is on: the first wave's bytes are not both zero. (The VMU has
    /// one beeper; the second wave's bytes are for a second it lacks.)
    pub fn beeping(&self) -> bool {
        self.beep & 0xFFFF != 0
    }
}

/// A handle on a VMU's card.
pub type CardRef = Rc<RefCell<Card>>;

impl Card {
    /// A card from a 128 KB image (a `.bin` VMU dump); `None` if it is the wrong size.
    pub fn from_image(image: Vec<u8>) -> Option<Card> {
        (image.len() == SIZE).then_some(Card { flash: image, lcd: [0; 192], dirty: false, clock_offset: 0, beep: 0 })
    }

    /// A blank card formatted the standard way, with root timestamp `stamp`
    /// (BCD century, year, month, day, hour, minute, second, weekday).
    pub fn formatted(stamp: [u8; 8]) -> Card {
        let mut flash = vec![0u8; SIZE];
        let put16 = |f: &mut Vec<u8>, at: usize, v: u16| f[at..at + 2].copy_from_slice(&v.to_le_bytes());
        // FAT (block 254): every block unallocated, except the system's own chains.
        let fat = 254 * BLOCK;
        for b in 0..BLOCKS {
            put16(&mut flash, fat + 2 * b, 0xFFFC);
        }
        put16(&mut flash, fat + 2 * 255, 0xFFFA); // root
        put16(&mut flash, fat + 2 * 254, 0xFFFA); // FAT
        for b in 242..=253 {
            put16(&mut flash, fat + 2 * b, b as u16 - 1); // directory, 253 down to 241
        }
        put16(&mut flash, fat + 2 * 241, 0xFFFA);
        // Root (block 255).
        let root = 255 * BLOCK;
        flash[root..root + 16].fill(0x55);
        flash[root + 0x30..root + 0x38].copy_from_slice(&stamp);
        for (off, v) in [(0x46, 254), (0x48, 1), (0x4A, 253), (0x4C, 13), (0x4E, 0), (0x50, 200)] {
            put16(&mut flash, root + off, v);
        }
        Card { flash, lcd: [0; 192], dirty: false, clock_offset: 0, beep: 0 }
    }
}

impl Card {
    /// [`Card::formatted`] stamped with the host's current UTC time.
    pub fn formatted_now() -> Card {
        let [a, b] = datetime(host_time());
        let bcd = |v: u32| ((v / 10) << 4 | v % 10) as u8;
        let year = a & 0xFFFF;
        Card::formatted([
            bcd(year / 100),
            bcd(year % 100),
            bcd((a >> 16) & 0xFF),
            bcd(a >> 24),
            bcd(b & 0xFF),
            bcd((b >> 8) & 0xFF),
            bcd((b >> 16) & 0xFF),
            bcd(b >> 24),
        ])
    }
}

pub struct Vmu {
    card: CardRef,
}

mod cmd {
    pub const DEVINFO: u32 = 1;
    pub const ALLINFO: u32 = 2;
    pub const RESET: u32 = 3;
    pub const KILL: u32 = 4;
    pub const GETCOND: u32 = 9;
    pub const GETMINFO: u32 = 10;
    pub const BREAD: u32 = 11;
    pub const BWRITE: u32 = 12;
    pub const BSYNC: u32 = 13;
    pub const SETCOND: u32 = 14;
}

mod resp {
    pub const DEVINFO: u32 = 5;
    pub const ALLINFO: u32 = 6;
    pub const OK: u32 = 7;
    pub const DATATRF: u32 = 8;
    pub const FILEERR: u32 = 0xFB;
    pub const AGAIN: u32 = 0xFC;
    pub const BADCMD: u32 = 0xFD;
    pub const BADFUNC: u32 = 0xFE;
}

/// The block a location word names, if it is on the card.
fn block_of(loc: u32) -> Option<usize> {
    let b = ((loc >> 16) & 0xFF) << 8 | loc >> 24;
    (b < BLOCKS as u32).then_some(b as usize)
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()))
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// The inverse of [`civil`].
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - (m <= 2) as i64;
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `vmu_datetime_t` for Unix time `t`, as two words.
pub fn datetime(t: i64) -> [u32; 2] {
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let (y, m, d) = civil(days);
    let weekday = (days + 3).rem_euclid(7) as u32; // 1970-01-01 was a Thursday (3 from Monday)
    let (hh, mm, ss) = ((secs / 3600) as u32, (secs / 60 % 60) as u32, (secs % 60) as u32);
    [y as u32 & 0xFFFF | m << 16 | d << 24, hh | mm << 8 | ss << 16 | weekday << 24]
}

/// Unix time for a `vmu_datetime_t`.
pub fn from_datetime(w: [u32; 2]) -> i64 {
    let (y, m, d) = ((w[0] & 0xFFFF) as i64, (w[0] >> 16) & 0xFF, w[0] >> 24);
    let (hh, mm, ss) = ((w[1] & 0xFF) as i64, ((w[1] >> 8) & 0xFF) as i64, ((w[1] >> 16) & 0xFF) as i64);
    days_from_civil(y, m.max(1), d.max(1)) * 86_400 + hh * 3600 + mm * 60 + ss
}

fn host_time() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Vmu {
    /// A VMU with `card` in it.
    pub fn new(card: Card) -> (Vmu, CardRef) {
        let card = Rc::new(RefCell::new(card));
        (Vmu { card: card.clone() }, card)
    }

    /// What `ALLINFO` adds to the device record: the console's VMU's.
    pub const VERSION: &'static [u8; 80] = b"Version 1.005,1998/12/09,315-6124-05,SEGA Visual Memory System BIOS Produced by ";

    /// The 112-byte device record, as little-endian words.
    pub fn devinfo() -> Vec<u32> {
        let mut b = Vec::with_capacity(112);
        for w in [FUNCTIONS, 0x403F_7E7E, 0x0010_0500, 0x0041_0F00] {
            b.extend(w.to_le_bytes());
        }
        b.push(0x02);
        b.push(0);
        b.extend(format!("{:<30}", "Visual Memory").bytes());
        b.extend(format!("{:<60}", "Produced By or Under License From SEGA ENTERPRISES,LTD.").bytes());
        b.extend(124u16.to_le_bytes());
        b.extend(130u16.to_le_bytes());
        debug_assert_eq!(b.len(), 112);
        words(&b).collect()
    }

    fn memcard(&mut self, command: u32, f: &[u32]) -> Result<Vec<u32>, u32> {
        let loc = || f.get(2).copied().ok_or(resp::FILEERR);
        match command {
            cmd::GETMINFO => Ok(vec![
                FUNC_MEMCARD,
                255,                // total size - 1 in blocks (u16), partition 0
                255 | 254 << 16,    // root block, FAT block
                1 | 253 << 16,      // FAT size, directory block
                13 | 4 << 16,       // directory size, volume icon 4
                200 | 31 << 16,     // save area start, save area size
                0x80 << 16,
            ]),
            cmd::BREAD => {
                let loc = loc()?;
                let b = block_of(loc).ok_or(resp::FILEERR)?;
                let card = self.card.borrow();
                let mut r = vec![FUNC_MEMCARD, loc];
                r.extend(words(&card.flash[b * BLOCK..(b + 1) * BLOCK]));
                Ok(r)
            }
            cmd::BWRITE => {
                let loc = loc()?;
                let b = block_of(loc).ok_or(resp::FILEERR)?;
                let phase = ((loc >> 8) & 0xFF) as usize;
                let data = &f[3..];
                if phase > 3 || data.len() != 32 {
                    return Err(resp::FILEERR);
                }
                let mut card = self.card.borrow_mut();
                let at = b * BLOCK + 128 * phase;
                for (i, w) in data.iter().enumerate() {
                    card.flash[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
                }
                card.dirty = true;
                Err(resp::OK)
            }
            cmd::BSYNC => Err(resp::OK),
            _ => Err(resp::BADFUNC),
        }
    }

    fn lcd(&mut self, command: u32, f: &[u32]) -> Result<Vec<u32>, u32> {
        match command {
            cmd::BWRITE => {
                let mut card = self.card.borrow_mut();
                for (i, w) in f.iter().skip(3).take(48).enumerate() {
                    card.lcd[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
                }
                Err(resp::OK)
            }
            cmd::GETMINFO => Ok(vec![FUNC_LCD, 0x0210_1F2F]),
            _ => Err(resp::BADFUNC),
        }
    }

    fn clock(&mut self, command: u32, f: &[u32]) -> Result<Vec<u32>, u32> {
        match command {
            // Buttons, active low: none pressed.
            cmd::GETCOND => Ok(vec![FUNC_CLOCK, 0x0000_00FF]),
            cmd::BREAD => {
                let [a, b] = datetime(host_time() + self.card.borrow().clock_offset);
                Ok(vec![FUNC_CLOCK, a, b])
            }
            cmd::BWRITE if f.len() >= 5 => {
                let set = from_datetime([f[3], f[4]]);
                self.card.borrow_mut().clock_offset = set - host_time();
                Err(resp::OK)
            }
            cmd::SETCOND => {
                if let Some(&beep) = f.get(2) {
                    self.card.borrow_mut().beep = beep;
                }
                Err(resp::OK)
            }
            _ => Err(resp::BADFUNC),
        }
    }

    /// The frame's length (words after the header) a command needs at least.
    fn needs(command: u32) -> Option<usize> {
        match command {
            cmd::DEVINFO | cmd::ALLINFO | cmd::RESET | cmd::KILL => Some(0),
            cmd::GETCOND | cmd::GETMINFO | cmd::SETCOND => Some(1),
            cmd::BREAD | cmd::BWRITE | cmd::BSYNC => Some(2),
            _ => None,
        }
    }
}

impl MapleDevice for Vmu {
    /// The card, flash, LCD and clock (the host keeps its handle on the card to save it).
    fn save(&self) -> Vec<u8> {
        crate::state::to_bytes(&*self.card.borrow()).unwrap()
    }
    fn load(&mut self, state: &[u8]) -> Result<(), crate::state::Error> {
        *self.card.borrow_mut() = crate::state::from_bytes(state)?;
        Ok(())
    }

    fn screen(&self) -> Option<Screen> {
        let card = self.card.borrow();
        Some(Screen { lcd: card.lcd, beep: card.beep })
    }

    fn frame(&mut self, f: &[u32]) -> Option<Vec<u32>> {
        let h = *f.first()?;
        let (command, to, from) = (h & 0xFF, (h >> 8) & 0xFF, (h >> 16) & 0xFF);
        let reply = |code: u32, data: &[u32]| {
            let mut r = vec![code | from << 8 | to << 16 | (data.len() as u32) << 24];
            r.extend_from_slice(data);
            r
        };
        let func = f.get(1).copied().unwrap_or(0);
        let r = match Self::needs(command) {
            None => Err(resp::BADCMD),
            Some(n) if f.len() - 1 < n => Err(resp::AGAIN),
            Some(_) => self.answer(command, func, f),
        };
        Some(match (command, r) {
            (cmd::DEVINFO, Ok(d)) => reply(resp::DEVINFO, &d),
            (cmd::ALLINFO, Ok(d)) => reply(resp::ALLINFO, &d),
            (_, Ok(d)) => reply(resp::DATATRF, &d),
            (_, Err(resp::FILEERR)) => reply(resp::FILEERR, &[0x0400_0000]),
            (_, Err(code)) => reply(code, &[]),
        })
    }

    /// The console's VMU's pace (`hil/hw/maple_time_vmu.txt`), by answer.
    fn reply_time(&self, frame: &[u32], reply: &[u32]) -> ReplyTime {
        const DATA: u64 = 8803;
        let (command, func) = (frame[0] & 0xFF, frame.get(1).copied().unwrap_or(0));
        let code = reply.first().map_or(0, |h| h & 0xFF);
        let rt = |first: u64, per_word: u64, tail: i64| ReplyTime { first, per_word, tail, starts: first + per_word };
        // A short answer: all of it lands at its end, this long after the frame.
        let total = |cycles: u64| rt(cycles - DATA * reply.len() as u64, DATA, 0);
        match (code, command, func) {
            (resp::DEVINFO, ..) => rt(10_480, 11_227, 5650),
            (resp::ALLINFO, ..) => rt(10_930, 11_226, 14_850),
            (resp::DATATRF, cmd::BREAD, FUNC_MEMCARD) => rt(60_350, DATA, -16_230),
            (resp::DATATRF, cmd::GETMINFO, FUNC_MEMCARD) => rt(47_690, DATA, 1120),
            (resp::DATATRF, cmd::GETMINFO, _) => total(53_920),
            (resp::DATATRF, cmd::BREAD, _) => total(47_990),
            (resp::DATATRF, ..) => total(41_170),
            (resp::FILEERR, ..) => total(52_600),
            (resp::BADFUNC, cmd::GETCOND, _) => total(34_380),
            (resp::BADFUNC, ..) => total(31_960),
            (resp::AGAIN, cmd::GETCOND, _) => total(27_090),
            (resp::AGAIN, ..) => total(25_180),
            (resp::OK, ..) => total(170_330),
            _ => total(26_330),
        }
    }
}

impl Vmu {
    fn answer(&mut self, command: u32, func: u32, f: &[u32]) -> Result<Vec<u32>, u32> {
        match command {
            cmd::DEVINFO => Ok(Self::devinfo()),
            cmd::ALLINFO => {
                let mut d = Self::devinfo();
                d.extend(words(Self::VERSION));
                Ok(d)
            }
            cmd::RESET | cmd::KILL => Err(resp::OK),
            _ => match func {
                FUNC_MEMCARD => self.memcard(command, f),
                FUNC_LCD => self.lcd(command, f),
                FUNC_CLOCK => self.clock(command, f),
                _ => Err(resp::BADFUNC),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request from the host on port A to unit 1 (address 0x01).
    fn req(cmd: u32, data: &[u32]) -> Vec<u32> {
        let mut f = vec![cmd | 0x01 << 8 | (data.len() as u32) << 24];
        f.extend_from_slice(data);
        f
    }

    fn loc(block: u32, phase: u32) -> u32 {
        (block & 0xFF) << 24 | (block >> 8) << 16 | phase << 8
    }

    fn vmu() -> (Vmu, CardRef) {
        Vmu::new(Card::formatted([0x20, 0x26, 0x11, 0x27, 0x12, 0, 0, 4]))
    }

    #[test]
    fn devinfo_says_official_vmu() {
        let (mut v, _) = vmu();
        let r = v.frame(&req(cmd::DEVINFO, &[])).unwrap();
        assert_eq!(r[0], 5 | 0x01 << 16 | 28 << 24);
        assert_eq!(&r[1..3], &[FUNCTIONS, 0x403F_7E7E]);
        let bytes: Vec<u8> = r[1..].iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(&bytes[18..48], b"Visual Memory                 ");
    }

    #[test]
    fn block_write_in_four_phases_then_read_back() {
        let (mut v, card) = vmu();
        for phase in 0..4u32 {
            let mut d = vec![FUNC_MEMCARD, loc(7, phase)];
            d.extend((0..32).map(|i| phase << 8 | i));
            assert_eq!(v.frame(&req(cmd::BWRITE, &d)).unwrap(), vec![7 | 0x01 << 16]);
        }
        assert_eq!(v.frame(&req(cmd::BSYNC, &[FUNC_MEMCARD, loc(7, 4)])).unwrap()[0] & 0xFF, 7);
        assert!(card.borrow().dirty);
        let r = v.frame(&req(cmd::BREAD, &[FUNC_MEMCARD, loc(7, 0)])).unwrap();
        assert_eq!(r[0], 8 | 0x01 << 16 | 130 << 24);
        assert_eq!(&r[1..3], &[FUNC_MEMCARD, loc(7, 0)]);
        assert_eq!(r[3], 0);
        assert_eq!(r[3 + 32 + 5], 1 << 8 | 5);
        assert_eq!(r[3 + 127], 3 << 8 | 31);
        assert_eq!(card.borrow().flash[7 * 512 + 128 * 3 + 4 * 31 + 1], 3);
    }

    #[test]
    fn formatted_root_and_fat() {
        let (mut v, _) = vmu();
        let r = v.frame(&req(cmd::BREAD, &[FUNC_MEMCARD, loc(255, 0)])).unwrap();
        let root: Vec<u8> = r[3..].iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(&root[..16], &[0x55; 16]);
        let at = |o: usize| u16::from_le_bytes([root[o], root[o + 1]]);
        assert_eq!((at(0x46), at(0x48), at(0x4A), at(0x4C), at(0x50)), (254, 1, 253, 13, 200));
        let r = v.frame(&req(cmd::BREAD, &[FUNC_MEMCARD, loc(254, 0)])).unwrap();
        let fat: Vec<u8> = r[3..].iter().flat_map(|w| w.to_le_bytes()).collect();
        let e = |b: usize| u16::from_le_bytes([fat[2 * b], fat[2 * b + 1]]);
        assert_eq!((e(0), e(199), e(253), e(242), e(241), e(254), e(255)), (0xFFFC, 0xFFFC, 252, 241, 0xFFFA, 0xFFFA, 0xFFFA));
    }

    #[test]
    fn clock_lcd_and_errors() {
        let (mut v, card) = vmu();
        assert_eq!(v.frame(&req(cmd::GETCOND, &[FUNC_CLOCK])).unwrap(), vec![8 | 0x01 << 16 | 2 << 24, FUNC_CLOCK, 0xFF]);
        // 2000-03-01 12:34:56 was a Wednesday (2).
        let t = from_datetime([2000 | 3 << 16 | 1 << 24, 12 | 34 << 8 | 56 << 16]);
        assert_eq!(t, 951_914_096);
        assert_eq!(datetime(t), [2000 | 3 << 16 | 1 << 24, 12 | 34 << 8 | 56 << 16 | 2 << 24]);
        let set = datetime(t);
        assert_eq!(v.frame(&req(cmd::BWRITE, &[FUNC_CLOCK, 0, set[0], set[1]])).unwrap()[0] & 0xFF, 7);
        let r = v.frame(&req(cmd::BREAD, &[FUNC_CLOCK, 0])).unwrap();
        assert!(from_datetime([r[2], r[3]]).abs_diff(t) <= 2);
        let mut lcd = vec![FUNC_LCD, 0];
        lcd.extend([0xFFFF_FFFFu32; 48]);
        v.frame(&req(cmd::BWRITE, &lcd));
        assert_eq!(card.borrow().lcd, [0xFF; 192]);
        assert_eq!(v.frame(&req(cmd::BREAD, &[FUNC_MEMCARD, loc(256, 0)])).unwrap()[0] & 0xFF, 0xFB);
        assert_eq!(v.frame(&req(cmd::GETCOND, &[0x0100_0000])).unwrap()[0] & 0xFF, 0xFE);
        assert_eq!(v.frame(&req(cmd::GETCOND, &[FUNC_MEMCARD, 0])).unwrap()[0] & 0xFF, 0xFE);
        assert_eq!(v.frame(&req(0x20, &[FUNC_MEMCARD; 16])).unwrap()[0] & 0xFF, 0xFD);
        assert_eq!(v.frame(&req(cmd::BREAD, &[FUNC_MEMCARD])).unwrap()[0] & 0xFF, 0xFC);
    }

    /// What a host's window is given: the picture's dots where they were sent, and the
    /// beeper's word, which a save state keeps.
    #[test]
    fn the_screen_is_the_picture_as_sent_and_the_beeper() {
        let (mut v, _) = vmu();
        let blank = v.screen().unwrap();
        assert!(blank.lcd == [0; 192] && !blank.beeping());
        // Byte 0 0x80, byte 5 0x01, byte 6 0x40, byte 191 0x01: the four corners but one,
        // and the second dot of the second row.
        let mut bytes = [0u8; 192];
        (bytes[0], bytes[5], bytes[6], bytes[191]) = (0x80, 0x01, 0x40, 0x01);
        let mut lcd = vec![FUNC_LCD, 0];
        lcd.extend(words(&bytes));
        assert_eq!(v.frame(&req(cmd::BWRITE, &lcd)).unwrap()[0] & 0xFF, 7);
        let s = v.screen().unwrap();
        assert_eq!(s.lcd, bytes);
        let lit: Vec<(usize, usize)> = (0..Screen::HEIGHT).flat_map(|y| (0..Screen::WIDTH).map(move |x| (x, y))).filter(|&(x, y)| s.dot(x, y)).collect();
        assert_eq!(lit, [(0, 0), (47, 0), (1, 1), (47, 31)]);
        // The beeper: on with the first wave's bytes, off with none or only the second's.
        for (word, on) in [(0x0000_65F0u32, true), (0x0000_0001, true), (0x0000_0100, true), (0x65F0_0000, false), (0, false)] {
            assert_eq!(v.frame(&req(cmd::SETCOND, &[FUNC_CLOCK, word])).unwrap()[0] & 0xFF, 7);
            let s = v.screen().unwrap();
            assert_eq!((s.beep, s.beeping()), (word, on), "{word:08x}");
        }
        v.frame(&req(cmd::SETCOND, &[FUNC_CLOCK, 0x0000_65F0]));
        // A SETCOND with no word changes nothing.
        assert_eq!(v.frame(&req(cmd::SETCOND, &[FUNC_CLOCK])).unwrap()[0] & 0xFF, 7);
        let (kept, state) = (v.screen().unwrap(), v.save());
        let (mut other, _) = vmu();
        other.load(&state).unwrap();
        assert_eq!(other.screen().unwrap(), kept);
        assert_eq!((kept.beep, kept.lcd), (0x0000_65F0, bytes));
    }

    /// Every reply the console's VMU gave `hil/tests/maple_info` and `maple_time`
    /// (`hil/hw/maple_info_vmu.txt`, the V lines of `maple_time_vmu.txt`), word for word:
    /// all but the clock's date and the card's contents, and past a reply's own words.
    #[test]
    fn replies_as_the_consoles_vmu() {
        let (mut v, _) = vmu();
        let mut n = 0;
        let hex = |t: &str| u32::from_str_radix(t, 16).unwrap();
        for l in include_str!("../../../../hil/hw/maple_info_vmu.txt").lines().filter(|l| l.starts_with("M A1 ")) {
            let (ask, got) = l.split_once(" |").unwrap();
            let ask: Vec<&str> = ask.split(' ').collect();
            let got: Vec<&str> = got.split_whitespace().collect();
            let code = match got.first().map(|t| t.parse::<i32>()) {
                Some(Ok(c)) => c as u8 as u32,
                _ => resp::BADFUNC, // KOS printed its error instead
            };
            let cmd: u32 = ask[2].parse().unwrap();
            let words: Vec<u32> = ask[3..].iter().map(|t| hex(t)).collect();
            let r = v.frame(&req(cmd, &words)).unwrap();
            assert_eq!(r[0] & 0xFF, code, "{l}");
            if code == resp::BADFUNC && got.first().is_none_or(|t| t.parse::<i32>().is_err()) {
                n += 1;
                continue;
            }
            let data: Vec<u32> = got[4..].iter().map(|t| hex(t)).collect();
            assert_eq!(r[0] >> 24, hex(got[3]), "{l}");
            if !(cmd == cmd::BREAD && words[0] == FUNC_CLOCK) {
                assert_eq!(&r[1..], &data[..], "{l}");
            }
            n += 1;
        }
        // maple_time's V lines: an entry's first 10 words as they landed.
        let mut cases = std::collections::HashMap::new();
        for l in include_str!("../../../../hil/hw/maple_time_vmu.txt").lines() {
            let f: Vec<&str> = l.split(' ').collect();
            match f[0] {
                "E" if f[3] == "A1" => {
                    cases.insert((f[1], f[2]), (f[4].parse::<u32>().unwrap(), f[5].parse::<usize>().unwrap(), hex(f[6]), hex(f[7])));
                }
                "V" => {
                    let Some(&(cmd, len, w0, w1)) = cases.get(&(f[1], f[3])) else { continue };
                    let mut words: Vec<u32> = (0..len as u32).map(|j| 0x1111_1111u32.wrapping_mul(j)).collect();
                    if len > 0 {
                        words[0] = w0;
                    }
                    if len > 1 {
                        words[1] = w1;
                    }
                    let hw: Vec<u32> = f[4..].iter().map(|t| hex(t)).collect();
                    if hw[0] == 0xFFFF_FFFF {
                        continue; // the timeout cut it off
                    }
                    let r = v.frame(&req(cmd, &words)).unwrap();
                    // The reply's header names port A's addresses here (the probe's, not KOS's).
                    assert_eq!(r[0] & 0xFF00_00FF, hw[0] & 0xFF00_00FF, "{l}");
                    let own = (hw[0] >> 24) as usize + 1;
                    let data = cmd != cmd::BREAD;
                    if data {
                        assert_eq!(&r[1..own.min(10)], &hw[1..own.min(10)], "{l}");
                    }
                    n += 1;
                }
                _ => {}
            }
        }
        assert!(n >= 60, "{n}");
    }
}
