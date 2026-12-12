//! The memory's share of each texture class's cost (`Costs::mem`), from pvr_timing's
//! round 1 with the display on: a render is slowed by the display's reads only where
//! the memory is its bottleneck, so a full-screen textured quad's time with the display
//! on gives how much of its texturing is the memory's. After a fit changes the texture
//! tables (`examples/texfit`), the shares that keep those times:
//!
//!   cargo run --release -p accucast-hil --example memshare
//!
//! Reads `hil/hw/pvr_timing.txt` (display on, start line 40: the whole render inside the
//! picture) and the scenes' dumps `hil/tools/texfit_data.py` lists
//! (`hil/out/texfit/data.txt`), and prints `mem: [...]` for `timing::COSTS`.
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;
use accucast_pvr::timing::{self, COSTS};
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // The console's medians, display on at line 40.
    let mut hw: std::collections::HashMap<String, Vec<u64>> = Default::default();
    for l in std::fs::read_to_string(root.join("hil/hw/pvr_timing.txt"))?.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() == 8 && f[0] == "R" && f[2] == "1" && f[3] == "40" {
            hw.entry(f[1].to_string()).or_default().push(f[7].parse()?);
        }
    }
    let data = std::fs::read_to_string(root.join("hil/out/texfit/data.txt"))?;
    let dump = |scene: &str| data.lines().find_map(|l| l.split_whitespace().collect::<Vec<_>>().as_slice().get(..4).filter(|f| f[3] == format!("r1:{scene}")).map(|f| f[0].to_string()));
    let mut mem = COSTS.mem;
    // A class's scene: the 16-bit twiddled, the non-twiddled, the palettes, VQ.
    // (5: a filtered texture's, `Costs::mem_bil`.)
    let mut mem_bil = COSTS.mem_bil;
    for (class, scene) in [(0, "tex_565_tw"), (1, "tex_565_lin"), (2, "tex_pal8"), (3, "tex_pal4"), (4, "tex_vq"), (5, "tex_565_bil")] {
        let Some(prefix) = dump(scene) else {
            println!("{scene}: no dump listed");
            continue;
        };
        let Some(times) = hw.get_mut(scene) else { continue };
        times.sort_unstable();
        let want = times[times.len() / 2] as f64;
        let vram = Vram::from_dump64(&std::fs::read(root.join(format!("{prefix}.vram")))?).ok_or_else(|| anyhow::anyhow!("VRAM dump size"))?;
        let regs = std::fs::read(root.join(format!("{prefix}.regs")))?;
        let f = timing::features(&vram, RegDump(&regs));
        let model = |share: f64| {
            let mut c = COSTS.clone();
            if class == 5 { c.mem_bil = share } else { c.mem[class] = share }
            timing::done_at(&timing::price(&f, &c), 0, |_| true)[2] as f64
        };
        let (mut lo, mut hi) = (0.0, 8.0);
        for _ in 0..50 {
            let mid = (lo + hi) / 2.0;
            if model(mid) < want { lo = mid } else { hi = mid }
        }
        let now = if class == 5 { COSTS.mem_bil } else { COSTS.mem[class] };
        println!("{scene}: console {want:.0}, share {now:.3} -> {lo:.3} ({:+.2}% -> {:+.2}%)", (model(now) / want - 1.0) * 100.0, (model(lo) / want - 1.0) * 100.0);
        if class == 5 { mem_bil = lo } else { mem[class] = lo }
    }
    println!("    mem: [{}],", mem.iter().map(|x| format!("{x:.3}")).collect::<Vec<_>>().join(", "));
    println!("    mem_bil: {mem_bil:.3},");
    Ok(())
}
