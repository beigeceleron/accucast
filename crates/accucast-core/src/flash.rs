//! The system flash's command protocol (`0020_0000-0021_FFFF`): a JEDEC-style 8-bit chip.
//!
//! | Cycles | Command |
//! |---|---|
//! | `AA`@5555, `55`@2AAA, `A0`@5555, data@addr | program a byte (bits only go 1 to 0) |
//! | `AA`@5555, `55`@2AAA, `80`@5555, `AA`@5555, `55`@2AAA, `30`@sector | erase a sector to FF |
//! | as above, then `10`@5555 | erase the chip |
//! | `F0` anywhere | reset to reading |
//!
//! Sectors are those of a top-boot part scaled to 128 KB, matching the console's
//! partitions: 64 KB, 32 KB, 8 KB, 8 KB, 16 KB. Programs and erases complete at once (a
//! data poll reads the final data), so no busy time is modelled.

const SECTORS: [(usize, usize); 5] = [(0x00000, 0x10000), (0x10000, 0x8000), (0x18000, 0x2000), (0x1A000, 0x2000), (0x1C000, 0x4000)];

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Read,
    Unlock1,
    Unlock2,
    Program,
    EraseSetup,
    EraseUnlock1,
    EraseUnlock2,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Flash {
    state: State,
    /// Set when the contents change; cleared by whoever saves them.
    pub dirty: bool,
}

impl Flash {
    /// A write of `v` at offset `o` into `mem` (the 128 KB image).
    pub fn write(&mut self, mem: &mut [u8], o: usize, v: u8) {
        let a = o & 0x7FFF;
        self.state = match (self.state, a, v) {
            (_, _, 0xF0) if self.state != State::Program => State::Read,
            (State::Read, 0x5555, 0xAA) => State::Unlock1,
            (State::Unlock1, 0x2AAA, 0x55) => State::Unlock2,
            (State::Unlock2, 0x5555, 0xA0) => State::Program,
            (State::Unlock2, 0x5555, 0x80) => State::EraseSetup,
            (State::Program, _, _) => {
                let old = mem[o];
                mem[o] &= v;
                self.dirty |= mem[o] != old;
                State::Read
            }
            (State::EraseSetup, 0x5555, 0xAA) => State::EraseUnlock1,
            (State::EraseUnlock1, 0x2AAA, 0x55) => State::EraseUnlock2,
            (State::EraseUnlock2, _, 0x30) => {
                if let Some(&(base, len)) = SECTORS.iter().find(|(b, l)| (*b..b + l).contains(&o)) {
                    self.erase(&mut mem[base..base + len]);
                }
                State::Read
            }
            (State::EraseUnlock2, 0x5555, 0x10) => {
                self.erase(mem);
                State::Read
            }
            _ => State::Read,
        };
    }

    fn erase(&mut self, m: &mut [u8]) {
        self.dirty |= m.iter().any(|&b| b != 0xFF);
        m.fill(0xFF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(f: &mut Flash, m: &mut [u8], seq: &[(usize, u8)]) {
        for &(a, v) in seq {
            f.write(m, a, v);
        }
    }

    #[test]
    fn programs_only_after_the_unlock() {
        let (mut f, mut m) = (Flash::default(), vec![0xFFu8; 0x20000]);
        f.write(&mut m, 0x1C040, 0x12);
        assert_eq!((m[0x1C040], f.dirty), (0xFF, false));
        cmd(&mut f, &mut m, &[(0x5555, 0xAA), (0x2AAA, 0x55), (0x5555, 0xA0), (0x1C040, 0x12)]);
        assert_eq!((m[0x1C040], f.dirty), (0x12, true));
        // Bits only go from 1 to 0.
        cmd(&mut f, &mut m, &[(0x5555, 0xAA), (0x2AAA, 0x55), (0x5555, 0xA0), (0x1C040, 0x21)]);
        assert_eq!(m[0x1C040], 0x00);
    }

    #[test]
    fn erases_one_sector() {
        let (mut f, mut m) = (Flash::default(), vec![0u8; 0x20000]);
        cmd(&mut f, &mut m, &[(0x5555, 0xAA), (0x2AAA, 0x55), (0x5555, 0x80), (0x5555, 0xAA), (0x2AAA, 0x55), (0x1C123, 0x30)]);
        assert!(m[0x1C000..].iter().all(|&b| b == 0xFF));
        assert!(m[..0x1C000].iter().all(|&b| b == 0));
    }
}
