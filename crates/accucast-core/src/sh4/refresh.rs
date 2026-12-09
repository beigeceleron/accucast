//! The bus state controller's refresh timer: `RTCSR` (`0xFF80_001C`), `RTCNT` (`20`),
//! `RTCOR` (`24`) and `RFCR` (`28`), 16-bit registers.
//!
//! A write takes effect only with its key in the top bits (`A5` in the upper byte; for
//! `RFCR`, `101001` in bits 15-10) and is otherwise ignored; a read gives the register
//! alone (the boot ROM writes `RTCSR = A510` and `RTCOR = A55E`, and the console reads
//! `0094` and `005E`). `RTCNT` counts the bus clock (two CPU cycles) divided by `RTCSR.CKS`
//! (4, 16, 64, ... 4096; 0 stops it); reaching `RTCOR` is a compare match: `RTCNT` starts
//! again from 0, `RTCSR.CMF` is set and `RFCR` counts one. `RTCSR.OVF` is set when `RFCR`
//! passes its limit (`RTCSR.LMTS`: 1024, or 512). `CMF` and `OVF` clear when written as 0.
//! The interrupts the flags can raise (`CMIE`, `OVIE`) are not modelled.
//!
//! The refreshes themselves, and what they cost the bus, are [`super::bsc`]'s (from the
//! ROM's setting: one every `0x5E` counts at CKIO/16).

pub const RTCSR: u32 = 0xFF80_001C;
pub const RTCNT: u32 = 0xFF80_0020;
pub const RTCOR: u32 = 0xFF80_0024;
pub const RFCR: u32 = 0xFF80_0028;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Refresh {
    /// `RTCSR`'s control bits: CMIE (6), CKS (5-3), OVIE (1), LMTS (0).
    control: u8,
    rtcor: u8,
    /// `RTCNT` at `base`, and compare matches before `base`.
    count0: u8,
    base: u64,
    before: u64,
    /// The total of compare matches when CMF and OVF were last cleared.
    cmf_mark: u64,
    ovf_mark: u64,
    /// `RFCR` as written, and the total of compare matches then.
    rfcr0: u16,
    rfcr_mark: u64,
}

impl Refresh {
    /// CPU cycles per count of `RTCNT`, or `None` when stopped.
    fn period(&self) -> Option<u64> {
        match (self.control >> 3) & 7 {
            0 => None,
            cks => Some(2 << (2 * cks)),
        }
    }

    /// (`RTCNT`, compare matches since power-on) at cycle `now`.
    fn at(&self, now: u64) -> (u8, u64) {
        let Some(p) = self.period() else { return (self.count0, self.before) };
        let n = self.count0 as u64 + now.saturating_sub(self.base) / p;
        if self.rtcor == 0 {
            return ((n & 0xFF) as u8, self.before);
        }
        let m = self.rtcor as u64;
        ((n % m) as u8, self.before + n / m)
    }

    /// Start counting afresh from `now` (a write changed the counter's setting).
    fn rebase(&mut self, now: u64) {
        let (count, total) = self.at(now);
        (self.count0, self.before, self.base) = (count, total, now);
    }

    fn rfcr(&self, total: u64) -> u64 {
        self.rfcr0 as u64 + (total - self.rfcr_mark)
    }

    fn limit(&self) -> u64 {
        if self.control & 1 != 0 { 512 } else { 1024 }
    }

    pub fn read(&self, w: u32, now: u64) -> u32 {
        let (count, total) = self.at(now);
        match w {
            RTCSR => {
                let cmf = total > self.cmf_mark;
                // RFCR passed its limit at a match after OVF was last cleared.
                let crossing = self.rfcr_mark + (self.limit() + 1).saturating_sub(self.rfcr0 as u64);
                let ovf = crossing > self.ovf_mark && crossing <= total;
                (self.control | (cmf as u8) << 7 | (ovf as u8) << 2) as u32
            }
            RTCNT => count as u32,
            RTCOR => self.rtcor as u32,
            _ => (self.rfcr(total) & 0x3FF) as u32,
        }
    }

    /// A write of `v` to the bytes `mask` selects (only the low halfword counts).
    pub fn write(&mut self, w: u32, v: u32, mask: u32, now: u64) {
        if mask & 0xFFFF != 0xFFFF {
            return;
        }
        let v = v as u16;
        match w {
            RFCR => {
                if v >> 10 == 0b101001 {
                    let (_, total) = self.at(now);
                    (self.rfcr0, self.rfcr_mark) = (v & 0x3FF, total);
                }
            }
            _ if v >> 8 != 0xA5 => {}
            RTCSR => {
                self.rebase(now);
                let (_, total) = self.at(now);
                if v & 0x80 == 0 {
                    self.cmf_mark = total;
                }
                if v & 0x04 == 0 {
                    self.ovf_mark = total;
                }
                self.control = v as u8 & 0x7B;
                self.base = now;
            }
            RTCNT => {
                self.rebase(now);
                self.count0 = v as u8;
            }
            _ => {
                self.rebase(now);
                self.rtcor = v as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The boot ROM's setting, read back as the console reads it.
    #[test]
    fn rom_setting_reads_as_on_the_console() {
        let mut r = Refresh::default();
        r.write(RTCOR, 0xA504, 0xFFFF, 0);
        r.write(RFCR, 0xA400, 0xFFFF, 0);
        r.write(RTCSR, 0xA510, 0xFFFF, 0);
        // CKIO/16: a count every 32 CPU cycles, a match every 4 counts.
        assert_eq!(r.read(RFCR, 32 * 4 * 17), 17);
        r.write(RTCOR, 0xA55E, 0xFFFF, 32 * 4 * 17);
        assert_eq!(r.read(RTCOR, 0), 0x5E);
        assert_eq!(r.read(RTCSR, 32 * 4 * 17), 0x90, "matches so far: CMF");
        // Long after, RFCR has passed 1024: OVF too.
        assert_eq!(r.read(RTCSR, 200_000_000), 0x94);
        // A write without the key does nothing; clearing the flags takes the key.
        r.write(RTCSR, 0x0010, 0xFFFF, 200_000_000);
        assert_eq!(r.read(RTCSR, 200_000_000), 0x94);
        r.write(RTCSR, 0xA510, 0xFFFF, 200_000_000);
        assert_eq!(r.read(RTCSR, 200_000_000), 0x10);
        assert_eq!(r.read(RTCSR, 200_000_000 + 32 * 0x5E), 0x90);
    }
}
