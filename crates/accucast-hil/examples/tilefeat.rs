//! A captured render's tiles as the time model counts them (`timing::features`), a line a
//! tile, for looking for structure against the console's per-tile times (`tilecmp`):
//!   tilefeat <dir>/frame_N
//! x y, then name=value (lists comma-separated): the model's isp, tsp and mem, and each
//! count of `TileFeatures`.
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;

fn list<T: std::fmt::Display>(v: &[T]) -> String {
    v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() == 2, "usage: tilefeat <dir>/frame_N");
    let vram = Vram::from_dump64(&std::fs::read(format!("{}.vram", a[1]))?).ok_or_else(|| anyhow::anyhow!("VRAM dump size"))?;
    let regs = std::fs::read(format!("{}.regs", a[1]))?;
    let regs = RegDump(&regs);
    let cfg = accucast_pvr::Config::from_regs(regs);
    let f = accucast_pvr::timing::features(&vram, regs);
    let w = accucast_pvr::timing::price(&f, &accucast_pvr::timing::COSTS);
    let regions: Vec<_> = accucast_pvr::objlist::regions(&vram, cfg.region_base, cfg.region_type2)
        .into_iter()
        .filter(|r| r.flush || r.lists.iter().any(|l| l.is_some()))
        .collect();
    for ((reg, t), tf) in regions.iter().zip(&w.tiles).zip(&f.tiles) {
        let tex_px: f32 = tf.tex.iter().map(|u| u.px).sum();
        println!(
            "{} {} isp={:.0} tsp={:.0} mem={:.0} tex_px={tex_px:.0} isp_entries={} isp_edges={} extra_tris={} isp_rows={} vis_entries={} runs={} op_prims={} op_entries={} op_edge_prims={} op_prim_rows={} vis_op={} vis_tr={} op_verts={} mix2={} mem_class={} tr_entries={} tr_layers={} tr_layers_vis={} tr_rows={} tr_px={:.0} tr_tri_rows={} passes={} spans={} crowd={:.1}/{:.1} tr_runs={}",
            reg.tile_x,
            reg.tile_y,
            t.isp,
            t.tsp,
            t.mem,
            tf.isp_entries,
            tf.isp_edges,
            tf.extra_tris,
            tf.isp_rows,
            tf.vis_entries,
            list(&tf.runs),
            tf.op_prims,
            tf.op_entries,
            tf.op_edge_prims,
            tf.op_prim_rows,
            tf.vis_op.iter().map(|e| format!("{}:{}", e.prims, e.px)).collect::<Vec<_>>().join(","),
            tf.vis_tr.iter().map(|e| format!("{}:{}", e.prims, e.px)).collect::<Vec<_>>().join(","),
            tf.op_verts,
            tf.mix2,
            tf.mem_class,
            tf.tr_entries,
            tf.tr_layers,
            tf.tr_layers_vis,
            tf.tr_rows,
            tf.tr_px,
            tf.tr_tri_rows,
            t.tr,
            tf.spans,
            tf.vis_op.iter().map(|e| e.crowd).sum::<f32>(),
            tf.vis_tr.iter().map(|e| e.crowd).sum::<f32>(),
            list(&tf.tr_runs),
        );
    }
    Ok(())
}
