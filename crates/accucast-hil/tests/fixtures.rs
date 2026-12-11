//! Runs every hardware fixture in `fixtures/` against the Vulkan renderer (accucast-pvr).

use accucast_hil::fb::FbLayout;
use accucast_hil::{Fixture, diff};
use std::path::Path;

fn fixtures() -> Vec<Fixture> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    Fixture::discover(&root).into_iter().map(|d| Fixture::load(&d).expect("fixture loads")).collect()
}

/// Fixtures are well-formed and the render target actually contains output.
#[test]
fn fixtures_are_valid() {
    for fx in fixtures() {
        let layout = FbLayout::from_write_regs(fx.regs());
        assert!(layout.width > 0 && layout.height > 0, "{}: bad layout {layout:?}", fx.meta.name);
        let pre = layout.decode_rgba8(&fx.vram_pre).unwrap();
        let post = layout.decode_rgba8(&fx.vram_post).unwrap();
        assert_ne!(pre, post, "{}: render did not change the framebuffer", fx.meta.name);
        if fx.meta.is_nondeterministic() {
            assert!(
                !fx.meta.notes.is_empty(),
                "{}: hardware re-render was not deterministic; investigate and record why in meta.json `notes`",
                fx.meta.name
            );
            eprintln!("note: {} is non-deterministic on hardware: {}", fx.meta.name, fx.meta.notes);
        }
    }
}

/// Renders a fixture's `vram_pre` and returns the VRAM image after the render.
fn render(r: &accucast_pvr::render::Renderer, fx: &Fixture) -> Vec<u8> {
    let mut vram = fx.vram_pre.clone();
    r.render(&mut vram, fx.regs()).unwrap_or_else(|e| panic!("{}: {e}", fx.meta.name));
    vram
}

fn renderer() -> accucast_pvr::render::Renderer {
    accucast_pvr::render::Renderer::new().expect("the PVR renders through Vulkan: a usable device is needed")
}

/// Fixtures the renderer reproduces bit-for-bit; these must not regress. Grow this
/// list as fixtures become exact (`accucast-hil render` shows the full scoreboard).
const EXACT: &[&str] = &[
    "modvol_blend_op",
    "blend_src_y7",
    "blend_src_y45",
    "blend_src_y20",
    "blend_src_y0",
    "blend_src_x13",
    "blend_src_x100",
    "bump_map",
    "bump_probe",
    "bump_tables",
    "bump_trig",
    "culling",
    "depth_compare",
    "env_stage",
    "fb_rgb0888",
    "fb_rgb555",
    "fb_rgb888",
    "fog_density",
    "fog_table",
    "fsaa",
    "guard_band",
    "mip_stage",
    "modvol_exclude",
    "modvol_include",
    "modvol_translucent",
    "opb_overflow",
    "opb_overflow_slow",
    "pal_argb1555",
    "pal_argb4444",
    "pal_argb8888",
    "pal_rgb565",
    "res_320x240",
    "rtt",
    "shading",
    "sprites",
    "subpixel",
    "tex_twiddled",
    "tex_uv_modes",
    "tile_edges",
    "tile_stress",
    "tr_layers",
    "tri_textured",
    "user_clip",
    "uv_eval",
    "uv_prod",
    "uv_recip",
    "uv_recip_hi",
    "yuv_stage",
    "z_cmp",
    "z_cmp_low",
    "z_cmp_one",
    "z_extremes",
    "z_flat",
    "z_flat_b",
    "z_ruler",
    "z_ruler_gt",
    "z_slope",
    "fbw_4444",
    "fbw_565_nodither",
    "ho_sub_6",
    "region_multipass",
    "region_noflush",
    "yscale_300",
    "yscale_400_c",
    "yscale_401",
    "yscale_401_c",
    "yscale_401_hi",
    "yscale_555",
    "yscale_800",
    "yscale_field1",
    "fbw_1555_a80",
    "fbw_1555_t0",
    "ho_grid_0",
    "ho_grid_5",
    "yscale_field2",
    "cull_many",
    "cull_many_big",
    "cull_modvol_2",
    "cull_modvol_3",
    "cull_val_inf",
    "cull_val_nan",
    "thin_h1",
    "thin_h2",
    "thin_h3",
    "thin_h4",
    "thin_h8",
    "thin_h16",
    "trstripe_w1",
    "trstripe_w2",
    "trstripe_w4",
    "trstripe_w8",
    "trstripe_w16",
    "trstripe_w32",
    "hidden_n1",
    "hidden_n4",
    "hidden_n16",
    "hidden_n64",
];

#[test]
fn exact_fixtures_stay_exact() {
    let r = renderer();
    let mut failures = Vec::new();
    for fx in fixtures().into_iter().filter(|f| EXACT.contains(&f.meta.name.as_str())) {
        let vram = render(&r, &fx);
        let layout = FbLayout::from_write_regs(fx.regs());
        let d = diff::diff_framebuffer(&layout, &fx.vram_post, &vram, 8).unwrap();
        if !d.is_identical() && !within_console_variation(&fx, &layout, &vram) {
            failures.push(format!("{}: {d}", fx.meta.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every pixel of the render is one the console produced in some run of the scene (the
/// fixture's capture or a repeat): exact as far as the console repeats itself.
fn within_console_variation(fx: &Fixture, layout: &FbLayout, vram: &[u8]) -> bool {
    if fx.repeats.is_empty() {
        return false;
    }
    let (hw, vk) = (layout.decode_rgba8(&fx.vram_post).unwrap(), layout.decode_rgba8(vram).unwrap());
    let mut samples: Vec<&[u8]> = vec![&hw];
    samples.extend(fx.repeats.iter().map(|r| &r[..]));
    diff::variation(&samples, &vk).within()
}

/// `tr_accum` cannot be bit-exact (two hardware captures of it differ in
/// about 9,300 pixels), but the secondary accumulation buffer must stay
/// within that noise: 183,669 pixels differed before it was modelled, 7,363
/// with it.
#[test]
fn secondary_buffer_within_hardware_noise() {
    let fx = fixtures().into_iter().find(|f| f.meta.name == "tr_accum").expect("tr_accum fixture");
    let vram = render(&renderer(), &fx);
    let layout = FbLayout::from_write_regs(fx.regs());
    let d = diff::diff_framebuffer(&layout, &fx.vram_post, &vram, 8).unwrap();
    assert!(d.differing <= 9_000, "tr_accum: {d}");
}

/// The goal: every repeatable fixture bit-for-bit.
#[test]
#[ignore = "not every fixture is exact yet: run `accucast-hil render` for the scoreboard"]
fn matches_hardware() {
    let r = renderer();
    let mut failures = Vec::new();
    for fx in fixtures() {
        if fx.meta.is_nondeterministic() {
            eprintln!("skipping {}: not a bit-exact target ({})", fx.meta.name, fx.meta.notes);
            continue;
        }
        let mut vram = fx.vram_pre.clone();
        if let Err(e) = r.render(&mut vram, fx.regs()) {
            failures.push(format!("{}: {e}", fx.meta.name));
            continue;
        }
        let layout = FbLayout::from_write_regs(fx.regs());
        let d = diff::diff_framebuffer(&layout, &fx.vram_post, &vram, 8).unwrap();
        if !d.is_identical() {
            failures.push(format!("{}: {d}", fx.meta.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
