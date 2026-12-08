//! Build a compute pipeline and report how long the driver took (a check on shader
//! size: GPU compilers inline everything). With a path, compiles that SPIR-V instead
//! of the renderer's.
fn main() -> anyhow::Result<()> {
    let t = std::time::Instant::now();
    if let Some(p) = std::env::args().nth(1) {
        let g = accucast_pvr::gpu::Gpu::new()?;
        let spv = std::fs::read(&p)?;
        let _k = g.kernel(&spv, 11, 12)?;
        println!("{}: {p} built in {:.1} s", g.name, t.elapsed().as_secs_f64());
        return Ok(());
    }
    let r = accucast_pvr::render::Renderer::new()?;
    println!("{}: pipeline built in {:.1} s", r.gpu.name, t.elapsed().as_secs_f64());
    Ok(())
}
