//! Runs the `hil/tests/cache_suite` scenarios against the cache model and
//! prints the same `CS <id> <name>: <values>` lines the console program does,
//! so `diff` shows every place the model disagrees with the hardware.
//!
//! Keep the scenarios in step with `hil/tests/cache_suite/main.c`.

use accucast_core::sh4::cache::{CacheBus, PhysMem, ccr::*};
use accucast_core::sh4::{Bus, CacheOp};

/// 64 KB of RAM mirrored through the address space; the scenarios only use
/// addresses that are distinct (or deliberately mirrored) modulo 64 KB.
struct Ram(Vec<u8>);

impl PhysMem for Ram {
    fn read8(&mut self, a: u32) -> u8 {
        self.0[(a & 0xFFFF) as usize]
    }
    fn read16(&mut self, a: u32) -> u16 {
        self.read8(a) as u16 | (self.read8(a + 1) as u16) << 8
    }
    fn read32(&mut self, a: u32) -> u32 {
        self.read16(a) as u32 | (self.read16(a + 2) as u32) << 16
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.0[(a & 0xFFFF) as usize] = v;
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.write8(a, v as u8);
        self.write8(a + 1, (v >> 8) as u8);
    }
    fn write32(&mut self, a: u32, v: u32) {
        self.write16(a, v as u16);
        self.write16(a + 2, (v >> 16) as u16);
    }
}

const A_P1: u32 = 0x8CC0_1000;
const A_P2: u32 = 0xACC0_1000;
const A_P0: u32 = 0x0CC0_1000;
const PHYS: u32 = 0x0CC0_1000;
const STUB_P1: u32 = 0x8CC0_1400;
const STUB_P2: u32 = 0xACC0_1400;
const CCR_REG: u32 = 0xFF00_001C;

fn oc_entry(a: u32) -> u32 {
    ((a & 0x1FFF_FFFF) >> 5) & 0x1FF
}
fn ic_entry(a: u32) -> u32 {
    ((a & 0x1FFF_FFFF) >> 5) & 0xFF
}
fn oc_arr(e: u32) -> u32 {
    0xF400_0000 | e << 5
}
fn oc_dat(e: u32) -> u32 {
    0xF500_0000 | e << 5
}
fn ic_arr(e: u32) -> u32 {
    0xF000_0000 | e << 5
}
fn ic_dat(e: u32) -> u32 {
    0xF100_0000 | e << 5
}

const NAMES: [&str; 23] = [
    "ccr_rw",
    "cache_off",
    "copy_back_mirror",
    "write_through_p1",
    "p0_policy",
    "ocbi",
    "ocbp",
    "movca",
    "alias_16k_and_oix",
    "oci_discards",
    "address_array",
    "data_array",
    "icache_stale",
    "icache_vs_dirty_ocache",
    "icache_arrays",
    "pref",
    "ora_ram",
    "movca_data",
    "assoc_write",
    "ocbwb_clean",
    "array_trace",
    "movca_pair",
    "ocbwb_trace",
];

struct S {
    b: CacheBus<Ram>,
    out: Vec<u32>,
}

impl S {
    fn rd(&mut self, a: u32) -> u32 {
        self.b.read32(a)
    }
    fn wr(&mut self, a: u32, v: u32) {
        self.b.write32(a, v)
    }
    fn out_rd(&mut self, a: u32) {
        let v = self.rd(a);
        self.out.push(v);
    }
    fn out_v(&mut self, v: u32) {
        self.out.push(v);
    }
    fn set_ccr(&mut self, v: u32) {
        self.wr(CCR_REG, v)
    }
    fn mark(&mut self, id: u32) {
        self.out.push(0xC0DE_0000 | id);
    }
    fn fresh(&mut self, c: u32) {
        self.set_ccr(c | OCI | ICI);
        for i in 0..16 {
            self.wr(A_P2 + 4 * i, 0x1000 + i);
            self.wr(A_P2 + 0x2000 + 4 * i, 0x2000 + i);
            self.wr(A_P2 + 0x4000 + 4 * i, 0x3000 + i);
        }
    }
    fn stub(&mut self, p: u32, v: u32) {
        self.wr(p, 0xE000_000B | v << 16);
    }
    /// What the console's `jsr` into the stub observes: `rts` then the delay slot's `mov #v,r0`.
    fn call_stub(&mut self, p1: u32) {
        let _ = self.b.fetch(p1);
        let w = self.b.fetch(p1 + 2);
        self.out.push((w & 0xFF) as u32);
    }
    fn op(&mut self, op: CacheOp, a: u32) {
        self.b.cache_op(op, a)
    }
    fn movca(&mut self, a: u32, v: u32) {
        self.b.cache_op(CacheOp::Movca, a);
        self.wr(a, v);
    }
}

/// The lines the console program prints for the same scenarios.
pub fn render() -> String {
    let mut text = String::new();
    let mut s = S {
        b: CacheBus::new(Ram(vec![0; 1 << 16])),
        out: vec![],
    };
    let e = oc_entry(PHYS);

    s.mark(0);
    s.set_ccr(0xFFFF_FFFF);
    s.out_rd(CCR_REG);
    s.set_ccr(0);
    s.out_rd(CCR_REG);
    s.set_ccr(OCE | CB | ICE);
    s.out_rd(CCR_REG);

    s.mark(1);
    s.fresh(0);
    s.wr(A_P1, 7);
    s.out_rd(A_P2);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);

    s.mark(2);
    s.fresh(OCE | CB);
    s.out_rd(A_P1);
    s.wr(A_P1, 0x2222_2222);
    s.out_rd(A_P2);
    s.op(CacheOp::Ocbwb, A_P1);
    s.out_rd(A_P2);
    s.wr(A_P2, 0x3333_3333);
    s.out_rd(A_P1);
    s.out_rd(A_P2);

    s.mark(3);
    s.fresh(OCE);
    s.wr(A_P1, 2);
    s.out_rd(A_P2);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.out_rd(A_P1);
    s.wr(A_P1, 3);
    s.out_rd(A_P2);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);

    s.mark(4);
    s.fresh(OCE | CB);
    s.wr(A_P0, 5);
    s.out_rd(A_P2);
    s.fresh(OCE | CB | WT);
    s.wr(A_P0, 6);
    s.out_rd(A_P2);

    s.mark(5);
    s.fresh(OCE | CB);
    s.wr(A_P1, 0x20);
    s.op(CacheOp::Ocbi, A_P1);
    s.out_rd(A_P2);
    s.out_rd(A_P1);

    s.mark(6);
    s.fresh(OCE | CB);
    s.wr(A_P1, 0x20);
    s.op(CacheOp::Ocbp, A_P1);
    s.out_rd(A_P2);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);

    s.mark(7);
    s.fresh(OCE | CB);
    s.movca(A_P1 + 8, 0x77);
    for i in 0..8 {
        s.out_rd(A_P1 + 4 * i);
    }
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Ocbwb, A_P1);
    for i in 0..8 {
        s.out_rd(A_P2 + 4 * i);
    }

    s.mark(8);
    s.fresh(OCE | CB);
    s.wr(A_P1, 9);
    s.out_rd(A_P1 + 0x4000);
    s.out_rd(A_P2);
    s.out_rd(A_P1);
    s.fresh(OCE | CB);
    s.wr(A_P1, 9);
    s.out_rd(A_P1 + 0x2000);
    s.out_rd(A_P2);
    s.fresh(OCE | CB);
    s.wr(A_P1, 9);
    s.out_rd(A_P1 + 0x0200_0000);
    s.out_rd(A_P2);
    s.fresh(OCE | CB | OIX);
    s.wr(A_P1, 9);
    s.out_rd(A_P1 + 0x2000);
    s.out_rd(A_P2);
    s.fresh(OCE | CB | OIX);
    s.wr(A_P1, 9);
    s.out_rd(A_P1 + 0x0200_0000);
    s.out_rd(A_P2);

    s.mark(9);
    s.fresh(OCE | CB);
    s.wr(A_P1, 2);
    s.set_ccr(OCE | CB | OCI);
    s.out_rd(A_P2);
    s.out_rd(A_P1);

    s.mark(10);
    s.fresh(OCE | CB);
    s.wr(A_P1 + 4, 9);
    s.out_rd(oc_arr(e));
    s.wr(oc_arr(e) | 8, (PHYS & 0x1FFF_FC00) | 1);
    s.out_rd(oc_arr(e));
    s.op(CacheOp::Ocbwb, A_P1);
    s.out_rd(A_P2 + 4);
    s.wr(A_P1 + 4, 9);
    s.wr(oc_arr(e), 0);
    s.out_rd(A_P2 + 4);
    s.out_rd(oc_arr(e));
    s.wr(oc_arr(e) | 8, 0x7FFFF << 10);
    s.out_rd(oc_arr(e));

    s.mark(11);
    s.fresh(OCE | CB);
    s.out_rd(A_P1);
    s.out_rd(oc_dat(e) + 4);
    s.out_rd(oc_dat(e) + 12);
    s.wr(oc_dat(e) + 8, 0xDEAD_0001);
    s.out_rd(A_P1 + 8);
    s.out_rd(A_P2 + 8);
    s.op(CacheOp::Ocbwb, A_P1);
    s.out_rd(A_P2 + 8);

    s.mark(12);
    s.fresh(ICE);
    s.stub(STUB_P2, 1);
    s.call_stub(STUB_P1);
    s.stub(STUB_P2, 2);
    s.call_stub(STUB_P1);
    s.set_ccr(ICE | ICI);
    s.call_stub(STUB_P1);

    s.mark(13);
    s.fresh(OCE | CB | ICE);
    s.stub(STUB_P2, 1);
    s.call_stub(STUB_P1);
    s.stub(STUB_P1, 2);
    s.call_stub(STUB_P1);
    s.op(CacheOp::Ocbwb, STUB_P1);
    s.call_stub(STUB_P1);
    s.set_ccr(OCE | CB | ICE | ICI);
    s.call_stub(STUB_P1);

    s.mark(14);
    s.fresh(ICE);
    let ie = ic_entry(STUB_P1);
    s.stub(STUB_P2, 1);
    s.call_stub(STUB_P1);
    s.out_rd(ic_arr(ie));
    s.out_rd(ic_dat(ie));
    s.wr(ic_arr(ie), 0);
    s.stub(STUB_P2, 2);
    s.call_stub(STUB_P1);
    s.out_rd(ic_arr(ie));

    s.mark(15);
    s.fresh(OCE | CB);
    s.op(CacheOp::Pref, A_P1);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Pref, A_P1 + 0x4000);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);

    s.mark(16);
    s.fresh(OCE | CB | ORA);
    s.wr(0x7C00_0020, 0xCAFE_F00D);
    s.out_rd(0x7C00_0020);
    for i in 0..64 {
        let _ = s.rd(A_P1 + 0x40 + 32 * i);
    }
    s.out_rd(0x7C00_0020);
    s.set_ccr(OCE | CB | ORA | OCI);
    s.out_rd(0x7C00_0020);

    s.mark(17);
    s.fresh(OCE | CB);
    for i in 0..8 {
        s.wr(oc_dat(e) + 4 * i, 0xAA00_0000 + i);
    }
    s.wr(oc_arr(e), 0x3FFF << 10);
    s.movca(A_P1 + 8, 0x77);
    for i in 0..8 {
        s.out_rd(A_P1 + 4 * i);
    }
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Ocbwb, A_P1);
    for i in 0..8 {
        s.out_rd(A_P2 + 4 * i);
    }

    s.mark(18);
    s.fresh(OCE | CB);
    s.wr(A_P1 + 4, 9);
    s.wr(oc_arr(e) | 8, (PHYS & 0x1FFF_FC00) | 1);
    s.out_rd(A_P2 + 4);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Ocbwb, A_P1);
    s.out_rd(A_P2 + 4);
    s.fresh(OCE | CB);
    s.wr(A_P1 + 4, 9);
    s.wr(oc_arr(e) | 8, PHYS & 0x1FFF_FC00);
    s.out_rd(A_P2 + 4);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.fresh(OCE | CB);
    s.wr(A_P1 + 4, 9);
    s.wr(oc_arr(e) | 8, (PHYS & 0x1FFF_FC00) | 3);
    s.out_rd(A_P2 + 4);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Ocbwb, A_P1);
    s.out_rd(A_P2 + 4);

    s.mark(19);
    s.fresh(OCE | CB);
    let _ = s.rd(A_P1);
    s.wr(oc_dat(e), 0xBEEF_0002);
    s.op(CacheOp::Ocbwb, A_P1);
    s.out_rd(A_P2);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.wr(oc_arr(e) | 8, (PHYS & 0x1FFF_FC00) | 3);
    s.op(CacheOp::Ocbwb, A_P1);
    s.out_rd(A_P2);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);

    s.mark(20);
    s.fresh(OCE | CB);
    for _ in 0..1 {
        let v = s.rd(oc_arr(e)) & 3;
        s.out_v(v);
    }
    s.out_rd(A_P1);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.wr(oc_dat(e), 0xBEEF_0003);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Ocbwb, A_P1);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.out_rd(A_P2);
    s.wr(A_P1, 0x55);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Ocbwb, A_P1);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.out_rd(A_P2);

    s.mark(21);
    for k in [0u32, 1, 3, 6] {
        s.fresh(OCE | CB);
        for i in 0..8 {
            s.wr(oc_dat(e) + 4 * i, 0xAA00_0000 + i);
        }
        s.wr(oc_arr(e), 0x3FFF << 10);
        s.movca(A_P1 + 4 * k, 0x77);
        for i in 0..8 {
            s.out_rd(A_P1 + 4 * i);
        }
    }

    s.mark(22);
    s.fresh(OCE | CB);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    let _ = s.rd(A_P1);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.wr(oc_dat(e), 0xBEEF_0002);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.op(CacheOp::Ocbwb, A_P1);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.out_rd(A_P2);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);
    s.out_rd(A_P1);
    let v = s.rd(oc_arr(e)) & 3;
    s.out_v(v);

    let mut line = String::new();
    for w in &s.out {
        if w >> 16 == 0xC0DE {
            let id = (w & 0xFFFF) as usize;
            if !line.is_empty() {
                text += &format!("{line}\n");
            }
            line = format!("CS {:2} {}:", id, NAMES[id]);
        } else {
            line += &format!(" {:08x}", w);
        }
    }
    text += &format!("{line}\nCS end\n");
    text
}

#[allow(dead_code)]
fn main() {
    print!("{}", render());
}
