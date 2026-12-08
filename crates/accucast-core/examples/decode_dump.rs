//! Print `<opcode hex> <1 if the manual defines it, 0 if not>` for all 65,536 opcodes,
//! for comparison against `objdump -m sh4` (see docs/sh4-core.md).
use accucast_core::sh4::{Op, defined};

fn main() {
    for w in 0..=0xFFFFu16 {
        println!("{w:04x} {}", (defined(w) != Op::Illegal) as u8);
    }
}
