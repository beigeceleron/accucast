//! A stand-in for the boot ROM's system calls, for programs started without a
//! ROM image (as from dcload-ip, which the real ROM booted before them).
//!
//! The ROM leaves six vectors in RAM (KOS kernel/arch/dreamcast/hardware/syscalls.c):
//!
//! | Vector | Calls | Function selector |
//! |---|---|---|
//! | `0x8C00_00B0` | system information | R7 |
//! | `0x8C00_00B4` | ROM font | R1 |
//! | `0x8C00_00B8` | flash memory | R7 |
//! | `0x8C00_00BC` | GD-ROM (R6 = 0) and "misc" (R6 = -1) | R7 |
//! | `0x8C00_00C0` | second GD-ROM vector, unused by KOS | R7 |
//! | `0x8C00_00E0` | reset / BIOS menu / CD menu | R4 |
//!
//! [`Bios::install`] points each at an `RTS; NOP` of its own at [`STUBS`]; the
//! machine loop serves a call there in Rust and returns to PR.
//!
//! What the calls do here (none of this is checked against the real ROM):
//! - system info: init does nothing; the console ID is all zeros at
//!   `0x8C00_0068`, where the ROM keeps it; icons fail.
//! - font: the address is `0xA010_0020`, the font's place in the ROM, which
//!   holds the ROM image the machine was given; lock and unlock
//!   succeed.
//! - flash: info fails, read copies from the flash region, write and delete fail.
//! - GD-ROM: the drive has no disc. Commands are refused (handle 0), checking
//!   any command reports it failed with "no disc", and the rest do nothing.
//! - misc: init and set-vector succeed.
//! - system: every request (reset, menus) stops the machine.

use crate::sh4::cache::PhysMem;
use crate::sh4::{Bus, Cpu};

/// The vectors, in the order of [`Vector`].
pub const VECTORS: [u32; 6] = [0x8C00_00B0, 0x8C00_00B4, 0x8C00_00B8, 0x8C00_00BC, 0x8C00_00C0, 0x8C00_00E0];
/// First stub; vector `i` points at `STUBS + 0x10 * i`. Inside the ROM's own
/// work area (`0x8C00_0000-0x8C00_3FFF`), which programs leave alone.
pub const STUBS: u32 = 0x8C00_0800;
/// Where the ROM keeps the 8-byte console ID.
pub const SYSINFO_ID: u32 = 0x8C00_0068;
/// The ROM font inside the boot ROM.
pub const FONT: u32 = 0xA010_0020;
const FLASH: u32 = 0xA020_0000;
const FLASH_SIZE: u32 = 0x2_0000;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vector {
    Sysinfo,
    Font,
    Flash,
    GdromMisc,
    Gdrom2,
    System,
}

const ALL: [Vector; 6] = [Vector::Sysinfo, Vector::Font, Vector::Flash, Vector::GdromMisc, Vector::Gdrom2, Vector::System];

/// What a call asks of the machine.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    /// The program asked for a reset or one of the ROM's menus (R4 the request).
    System(u32),
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct Bios {
    /// Calls served: (vector, function, return value), for tests and tracing.
    pub calls: Vec<(Vector, u32, u32)>,
}

impl Bios {
    pub fn new() -> Self {
        Self::default()
    }

    /// Write the vectors and their stubs.
    pub fn install(mem: &mut impl PhysMem) {
        for (i, v) in VECTORS.iter().enumerate() {
            let stub = STUBS + 0x10 * i as u32;
            mem.write32(v & 0x1FFF_FFFF, stub);
            mem.write32(stub & 0x1FFF_FFFF, 0x0009_000B);
        }
    }

    /// The vector whose stub is at `pc`, if any.
    pub fn at_entry(pc: u32) -> Option<Vector> {
        let off = (pc & 0x1FFF_FFFF).wrapping_sub(STUBS & 0x1FFF_FFFF);
        (off % 0x10 == 0).then(|| ALL.get((off / 0x10) as usize).copied()).flatten()
    }

    /// Serve the call at `v`'s stub: set R0 and return to PR.
    pub fn call(&mut self, v: Vector, cpu: &mut Cpu, bus: &mut impl Bus) -> Outcome {
        const FAIL: u32 = u32::MAX;
        let (r4, r5, r6, r7) = (cpu.r[4], cpu.r[5], cpu.r[6], cpu.r[7]);
        let func = if v == Vector::Font { cpu.r[1] } else { r7 };
        let mut outcome = Outcome::Continue;
        let ret = match v {
            Vector::Sysinfo => match func {
                0 => 0,
                3 => SYSINFO_ID,
                _ => FAIL,
            },
            Vector::Font => match func {
                0 => FONT,
                _ => 0,
            },
            Vector::Flash => match func {
                1 if r4.checked_add(r6).is_some_and(|end| end <= FLASH_SIZE) => {
                    for i in 0..r6 {
                        let b = bus.read8(FLASH + r4 + i);
                        bus.write8(r5.wrapping_add(i), b);
                    }
                    r6
                }
                _ => FAIL,
            },
            Vector::GdromMisc if r6 == u32::MAX => 0,
            Vector::GdromMisc | Vector::Gdrom2 => match func {
                // check drive: no disc
                4 => {
                    bus.write32(r4, 7);
                    bus.write32(r4.wrapping_add(4), 0);
                    0
                }
                // send command: refused
                0 => 0,
                // check command: failed, no disc
                1 => {
                    if r5 != 0 {
                        bus.write32(r5, 1);
                        bus.write32(r5.wrapping_add(4), 0);
                        bus.write32(r5.wrapping_add(8), 0);
                        bus.write32(r5.wrapping_add(12), 0);
                    }
                    FAIL
                }
                _ => 0,
            },
            Vector::System => {
                outcome = Outcome::System(r4);
                0
            }
        };
        self.calls.push((v, func, ret));
        cpu.r[0] = ret;
        cpu.pc = cpu.pr;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stubs_are_found_by_pc() {
        assert_eq!(Bios::at_entry(STUBS), Some(Vector::Sysinfo));
        assert_eq!(Bios::at_entry(0xAC00_0850), Some(Vector::System));
        assert_eq!(Bios::at_entry(STUBS + 2), None);
        assert_eq!(Bios::at_entry(STUBS + 0x60), None);
        assert_eq!(Bios::at_entry(STUBS - 0x10), None);
    }
}
