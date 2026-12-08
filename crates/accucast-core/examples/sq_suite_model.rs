//! Runs the `hil/tests/sq_suite` scenarios against the Store Queue model and
//! prints the same `SQ <id> <name>: <values>` lines the console program does.
//! Keep in step with `hil/tests/sq_suite/main.c`.

use accucast_core::memmap::Dreamcast;
use accucast_core::sh4::cache::{CacheBus, PhysMem, sq};
use accucast_core::sh4::{Bus, CacheOp};

const DEST: u32 = 0x0CC0_2000;
const DEST_SQ_OFF: u32 = 0x00C0_2000;
const NAMES: [&str; 4] = ["qacr_rw", "flush_sq0", "flush_sq1", "stale_words"];

/// The lines the console program prints for the same scenarios.
pub fn render() -> String {
    let mut text = String::new();
    let mut b = CacheBus::new(Dreamcast::new());
    let mut out: Vec<u32> = vec![];
    let mark = |out: &mut Vec<u32>, id: u32| out.push(0xC0DE_0000 | id);
    let clear = |b: &mut CacheBus<Dreamcast>| {
        for i in 0..0x80 {
            b.mem.write32(DEST + 4 * i, 0xD000_0000 + i);
        }
    };
    let dump = |b: &mut CacheBus<Dreamcast>, out: &mut Vec<u32>, off: u32| {
        for i in 0..8 {
            out.push(b.mem.read32(DEST + off + 4 * i));
        }
    };

    mark(&mut out, 0);
    b.write32(sq::QACR0, 0xFFFF_FFFF);
    out.push(b.read32(sq::QACR0));
    b.write32(sq::QACR1, 0x5A);
    out.push(b.read32(sq::QACR1));
    b.write32(sq::QACR0, 0);
    b.write32(sq::QACR1, 0);

    mark(&mut out, 1);
    clear(&mut b);
    b.write32(sq::QACR0, 0x0C);
    for i in 0..8 {
        b.write32(sq::BASE + 4 * i, 0x100 + i);
    }
    b.cache_op(CacheOp::Pref, sq::BASE + DEST_SQ_OFF);
    dump(&mut b, &mut out, 0);

    mark(&mut out, 2);
    clear(&mut b);
    b.write32(sq::QACR1, 0x0C);
    for i in 0..8 {
        b.write32(sq::BASE + 0x20 + 4 * i, 0x200 + i);
    }
    b.cache_op(CacheOp::Pref, sq::BASE + DEST_SQ_OFF + 0x60);
    dump(&mut b, &mut out, 0x60);

    mark(&mut out, 3);
    clear(&mut b);
    for i in 0..8 {
        b.write32(sq::BASE + 4 * i, 0x300 + i);
    }
    b.cache_op(CacheOp::Pref, sq::BASE + DEST_SQ_OFF + 0x100);
    b.write32(sq::BASE, 0x400);
    b.write32(sq::BASE + 4, 0x401);
    b.cache_op(CacheOp::Pref, sq::BASE + DEST_SQ_OFF + 0x140);
    dump(&mut b, &mut out, 0x140);

    for w in &out {
        if w >> 16 == 0xC0DE {
            let id = (w & 0xFFFF) as usize;
            text += &format!("\nSQ {:2} {}:", id, NAMES[id]);
        } else {
            text += &format!(" {:08x}", w);
        }
    }
    text += "\nSQ end\n";
    text
}

#[allow(dead_code)]
fn main() {
    print!("{}", render());
}
