//! List lengths per region of a fixture (opaque, punch-through, translucent), for the
//! GPU renderer's load balance: count, mean, the largest few.
use accucast_core::vram::Vram;
use accucast_hil::fixture::Fixture;
use accucast_pvr::{Config, objlist};

fn main() -> anyhow::Result<()> {
    for d in std::env::args().skip(1) {
        let fx = Fixture::load(&d)?;
        let vram = Vram::from_dump64(&fx.vram_pre).unwrap();
        let cfg = Config::from_regs(fx.regs());
        let mut lens: Vec<usize> = objlist::regions(&vram, cfg.region_base, cfg.region_type2)
            .iter()
            .map(|r| r.lists.iter().flatten().map(|&ol| objlist::polys(&vram, ol, cfg.param_base, true).len()).sum())
            .collect();
        let n = lens.len();
        let total: usize = lens.iter().sum();
        lens.sort_unstable_by(|a, b| b.cmp(a));
        println!("{}: {n} regions, {total} entries, mean {:.0}, largest {:?}", fx.meta.name, total as f64 / n as f64, &lens[..8.min(n)]);
    }
    Ok(())
}
