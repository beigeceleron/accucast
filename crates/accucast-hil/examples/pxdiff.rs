//! List every pixel where the Vulkan renderer's (accucast-pvr) render of a fixture differs
//! from the console's.
//!
//! `cargo run --release -p accucast-hil --example pxdiff -- <fixture> [max]`
//!
//! One line per pixel: x, y, console RGBA, emulator RGBA.

use accucast_hil::fb::FbLayout;
use accucast_hil::fixture::Fixture;
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = args.first().expect("usage: pxdiff <fixture> [max]");
    let max: usize = args.get(1).map(|s| s.parse().unwrap()).unwrap_or(usize::MAX);
    let fx = Fixture::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name))?;
    let mut vram = fx.vram_pre.clone();
    accucast_pvr::render::Renderer::new()?.render(&mut vram, fx.regs())?;
    let layout = FbLayout::from_write_regs(fx.regs());
    let hw = layout.decode_rgba8(&fx.vram_post)?;
    let vk = layout.decode_rgba8(&vram)?;
    let mut n = 0;
    for (i, (h, s)) in hw.chunks_exact(4).zip(vk.chunks_exact(4)).enumerate() {
        if h != s && n < max {
            n += 1;
            let (x, y) = (i as u32 % layout.width, i as u32 / layout.width);
            println!("{x:4} {y:4}  hw {:02x}{:02x}{:02x}{:02x}  vk {:02x}{:02x}{:02x}{:02x}", h[0], h[1], h[2], h[3], s[0], s[1], s[2], s[3]);
        }
    }
    Ok(())
}
