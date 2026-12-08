//! Dump the TA-related state of a fixture: registers, region array, and the
//! words of the object lists and parameter buffer. Exploration tool for the TA model.
use accucast_core::pvr_regs as r;
use accucast_core::vram::Vram;
use accucast_hil::fixture::Fixture;

fn main() -> anyhow::Result<()> {
    let name = std::env::args().nth(1).unwrap_or("tri_textured".into());
    let max: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(24);
    let fx = Fixture::load(format!("fixtures/{name}"))?;
    let regs = fx.regs();
    let vram = Vram::from_dump64(&fx.vram_pre).unwrap();
    for (n, o) in [
        ("PARAM_BASE", r::PARAM_BASE),
        ("REGION_BASE", r::REGION_BASE),
        ("TA_OL_BASE", r::TA_OL_BASE),
        ("TA_ISP_BASE", r::TA_ISP_BASE),
        ("TA_OL_LIMIT", r::TA_OL_LIMIT),
        ("TA_ISP_LIMIT", r::TA_ISP_LIMIT),
        ("TA_NEXT_OPB", r::TA_NEXT_OPB),
        ("TA_ISP_CURRENT", r::TA_ISP_CURRENT),
        ("TA_GLOB_TILE_CLIP", r::TA_GLOB_TILE_CLIP),
        ("TA_ALLOC_CTRL", r::TA_ALLOC_CTRL),
        ("TA_NEXT_OPB_INIT", r::TA_NEXT_OPB_INIT),
        ("TA_LIST_CONT", r::TA_LIST_CONT),
        ("FPU_PARAM_CFG", r::FPU_PARAM_CFG),
    ] {
        println!("{n:18} {:08x}", regs.get(o));
    }
    let base = regs.get(r::REGION_BASE);
    println!("region array at {base:08x}:");
    let mut a = base;
    for i in 0..max {
        let w: Vec<String> = (0..6)
            .map(|k| format!("{:08x}", vram.read32_32(a + 4 * k)))
            .collect();
        println!("  [{i}] {}", w.join(" "));
        if vram.read32_32(a) & 0x8000_0000 != 0 {
            break;
        }
        a += 24;
    }
    // Non-empty lists.
    let mut shown = 0;
    let mut a = base;
    loop {
        let ctrl = vram.read32_32(a);
        for k in 0..5 {
            let p = vram.read32_32(a + 4 + 4 * k);
            if p & 0x8000_0000 != 0 {
                continue;
            }
            let w0 = vram.read32_32(p & 0xFFFFFC);
            if w0 == 0xF000_0000 {
                continue;
            }
            if shown
                < std::env::var("SHOWN")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(6)
            {
                let mut ws = vec![];
                let mut q = p & 0xFFFFFC;
                for _ in 0..24 {
                    let w = vram.read32_32(q);
                    ws.push(format!("{w:08x}"));
                    q += 4;
                    if w >> 28 == 0xF {
                        break;
                    }
                }
                println!(
                    "tile ({}, {}) list {k} @ {p:08x}: {}",
                    (ctrl >> 2) & 63,
                    (ctrl >> 8) & 63,
                    ws.join(" ")
                );
                shown += 1;
            }
        }
        if ctrl & 0x8000_0000 != 0 {
            break;
        }
        a += 24;
    }
    let pb = regs.get(r::PARAM_BASE);
    let isp = regs.get(r::TA_ISP_BASE);
    println!("param buffer (TA_ISP_BASE {isp:08x}):");
    let pbase = std::env::var("PB")
        .ok()
        .map(|s| u32::from_str_radix(&s, 16).unwrap())
        .unwrap_or(isp);
    for i in 0..max {
        println!(
            "  +{:03x}: {:08x}",
            i * 4,
            vram.read32_32(pbase + 4 * i as u32)
        );
    }
    let ol = std::env::args()
        .nth(3)
        .map(|s| u32::from_str_radix(&s, 16).unwrap())
        .unwrap_or(regs.get(r::TA_OL_BASE));
    println!("object lists (TA_OL_BASE {ol:08x}):");
    for i in 0..max {
        println!(
            "  +{:03x}: {:08x}",
            i * 4,
            vram.read32_32(ol + 4 * i as u32)
        );
    }
    let _ = pb;
    Ok(())
}
