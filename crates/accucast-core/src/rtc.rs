//! The real-time clock in the AICA block: a 32-bit count of seconds since
//! 1950-01-01 00:00, kept by the console's battery.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0071_0000` | high 16 bits of the count (bits 15:0 of the word) |
//! | `0x0071_0004` | low 16 bits |
//! | `0x0071_0008` | bit 0: write enable (write only) |
//!
//! Writing 1 to the control register unlocks the count; a write to the low half
//! then stores it, and a write to the high half stores it and locks the count
//! again (KOS `hardware/rtc.c` writes low, then high, then clears the enable).
//! Writes while locked are ignored.
//!
//! The count goes up once a second of machine time (CPU cycles at
//! [`crate::spg::CPU_HZ`]). It starts from [`Rtc::new`]'s value, normally the
//! host's clock at power-on.

use crate::spg::CPU_HZ;

pub const BASE: u32 = 0x0071_0000;
pub const END: u32 = 0x0071_000B;
/// Seconds from 1950-01-01 to 1970-01-01.
pub const UNIX_DELTA: u64 = 631_152_000;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Rtc {
    /// The count at CPU cycle `since`.
    at: u32,
    since: u64,
    enabled: bool,
    /// The low half written while unlocked, waiting for the high half.
    low: Option<u16>,
}

impl Rtc {
    /// A clock reading `count` at cycle 0.
    pub fn new(count: u32) -> Self {
        Rtc { at: count, since: 0, enabled: false, low: None }
    }

    /// A clock set from the host's wall clock.
    pub fn from_host() -> Self {
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        Rtc::new((unix + UNIX_DELTA) as u32)
    }

    /// The count at CPU cycle `now`.
    pub fn count(&self, now: u64) -> u32 {
        self.at.wrapping_add((now.saturating_sub(self.since) / CPU_HZ) as u32)
    }

    fn set(&mut self, v: u32, now: u64) {
        // The second starts now.
        self.at = v;
        self.since = now;
    }

    /// Read the word at offset `off` (0, 4 or 8).
    pub fn read(&self, off: u32, now: u64) -> u32 {
        match off & !3 {
            0 => self.count(now) >> 16,
            4 => self.count(now) & 0xFFFF,
            _ => 0,
        }
    }

    pub fn write(&mut self, off: u32, v: u32, now: u64) {
        match off & !3 {
            8 => {
                self.enabled = v & 1 != 0;
                self.low = None;
            }
            4 if self.enabled => self.low = Some(v as u16),
            0 if self.enabled => {
                let low = self.low.take().map(u32::from).unwrap_or(self.count(now) & 0xFFFF);
                self.set((v & 0xFFFF) << 16 | low, now);
                self.enabled = false;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_seconds_of_machine_time() {
        let r = Rtc::new(0x1234_FFFF);
        assert_eq!((r.read(0, 0), r.read(4, 0)), (0x1234, 0xFFFF));
        assert_eq!((r.read(0, CPU_HZ), r.read(4, CPU_HZ)), (0x1235, 0));
        assert_eq!(r.read(4, CPU_HZ - 1), 0xFFFF);
    }

    #[test]
    fn writes_need_the_enable_and_the_high_half_locks() {
        let mut r = Rtc::new(100);
        r.write(4, 7, 0);
        r.write(0, 9, 0);
        assert_eq!(r.count(0), 100, "locked");
        // KOS: enable, low, high, disable.
        r.write(8, 1, 10);
        r.write(4, 0x5678, 10);
        r.write(0, 0x1234, 10);
        assert_eq!(r.count(10), 0x1234_5678);
        r.write(4, 0, 20);
        assert_eq!(r.count(20), 0x1234_5678, "the high write locked it");
        r.write(8, 0, 30);
        assert_eq!(r.count(10 + 2 * CPU_HZ), 0x1234_567A);
    }
}
