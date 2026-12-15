//! How long the renderer takes on a captured frame (host time): `renderbench
//! <dir>/frame_N [reps]`. Each repetition renders the frame as captured; the times are the
//! least of them, a part each: the preparation, the upload, the GPU (wall time from the
//! first submission to the last fence, and the GPU's own time by its timestamps) and the
//! readback.
use accucast_core::pvr_regs::RegDump;
use accucast_pvr::render::Renderer;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let prefix = a.get(1).ok_or_else(|| anyhow::anyhow!("usage: renderbench <dir>/frame_N [reps]"))?;
    let reps: u32 = a.get(2).map_or(Ok(10), |s| s.parse())?;
    let regs = std::fs::read(format!("{prefix}.regs"))?;
    let vram = std::fs::read(format!("{prefix}.vram"))?;
    let r = Renderer::new()?;
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    let mut best: Option<[f64; 5]> = None;
    let mut first = None;
    for i in 0..reps + 1 {
        let mut image = vram.clone();
        let st = r.render(&mut image, RegDump(&regs))?;
        let t = [ms(st.prep), ms(st.upload), ms(st.gpu), ms(st.gpu_busy), ms(st.readback)];
        if i == 0 {
            // (The first builds what the later ones find built.)
            first = Some((st.polys, st.entries, st.chains, st.soft_chains, st.sequential, t));
        } else {
            best = Some(best.map_or(t, |b| std::array::from_fn(|k| b[k].min(t[k]))));
        }
    }
    let (polys, entries, chains, soft, sequential, t0) = first.unwrap();
    let b = best.unwrap_or(t0);
    println!(
        "{polys} polygons, {entries} list entries, {chains} chains ({soft} soft{}): prep {:.2} ms, upload {:.2}, gpu {:.2} (the GPU's own {:.2}), readback {:.2}; the first render's gpu {:.2}",
        if sequential { ", in sequence" } else { "" },
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        t0[2]
    );
    Ok(())
}
