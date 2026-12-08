//! Histogram of object-list entry types in a fixture's lists (exploration).
use accucast_core::pvr_regs as r;
use accucast_core::vram::Vram;
use accucast_hil::fixture::Fixture;
use std::collections::BTreeMap;

fn main() -> anyhow::Result<()> {
    for name in std::env::args().skip(1) {
        let fx = Fixture::load(format!("fixtures/{name}"))?;
        let regs = fx.regs();
        let vram = Vram::from_dump64(&fx.vram_pre).unwrap();
        let base = regs.get(r::REGION_BASE);
        let mut hist: BTreeMap<String, usize> = BTreeMap::new();
        let mut a = base;
        loop {
            let ctrl = vram.read32_32(a);
            for k in 0..5 {
                let p = vram.read32_32(a + 4 + 4 * k);
                if p & 0x8000_0000 != 0 {
                    continue;
                }
                let mut q = p & 0xFFFFFC;
                for _ in 0..4096 {
                    let w = vram.read32_32(q);
                    q += 4;
                    let key = match w >> 29 {
                        0..=3 => format!(
                            "list{k} strip mask={:02x} skip={}",
                            (w >> 25) & 0x3f,
                            (w >> 21) & 7
                        ),
                        4 => format!(
                            "list{k} tri-array n={} skip={}",
                            ((w >> 25) & 15) + 1,
                            (w >> 21) & 7
                        ),
                        5 => format!(
                            "list{k} quad-array n={} skip={}",
                            ((w >> 25) & 15) + 1,
                            (w >> 21) & 7
                        ),
                        7 => {
                            if w & (1 << 28) != 0 {
                                *hist.entry(format!("list{k} END")).or_default() += 1;
                                break;
                            } else {
                                q = w & 0xFFFFFC;
                                format!("list{k} link")
                            }
                        }
                        _ => "other".into(),
                    };
                    *hist.entry(key).or_default() += 1;
                }
            }
            if ctrl & 0x8000_0000 != 0 {
                break;
            }
            a += 24;
        }
        println!("== {name}");
        for (k, v) in hist {
            println!("  {v:6} {k}");
        }
    }
    Ok(())
}
