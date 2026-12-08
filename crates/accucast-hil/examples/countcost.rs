//! How long `accucast_pvr::timing::work` takes on each fixture's VRAM (host time), for
//! keeping the render-time count cheap.
//!
//!   cargo run --release -p accucast-hil --example countcost
use accucast_core::vram::Vram;
use accucast_hil::fixture::Fixture;
use std::path::Path;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut rows = Vec::new();
    for d in std::fs::read_dir(&root)? {
        let d = d?.path();
        let Ok(fx) = Fixture::load(&d) else { continue };
        let vram = Vram::from_dump64(&fx.vram_pre).unwrap();
        let regs = fx.regs();
        let t0 = Instant::now();
        let mut n = 0;
        for _ in 0..5 {
            n = accucast_pvr::timing::work(&vram, regs).tiles.len();
        }
        rows.push((t0.elapsed().as_micros() / 5, n, d.file_name().unwrap().to_string_lossy().into_owned()));
    }
    rows.sort();
    for (us, n, name) in rows.iter().rev().take(12) {
        println!("{us:7} us {n:4} tiles  {name}");
    }
    Ok(())
}
