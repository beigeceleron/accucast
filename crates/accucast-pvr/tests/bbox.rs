//! prep.rs `tile_box` against the model: no sample `Setup::inside` accepts lies outside
//! the box, for triangles of every size and position, tiny ones far from the origin
//! (where the setup's truncation moves an edge most) included.

use accucast_pvr::Config;
use accucast_pvr::isp::Setup;
use accucast_pvr::param::{IspWord, Poly, TspWord, Vertex};
use accucast_pvr::prep::tile_box;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn cfg() -> Config {
    Config {
        param_base: 0,
        region_base: 0,
        region_type2: true,
        bg_tag: 0,
        bg_depth: 0.0,
        pixel_center: false,
        pt_alpha_ref: 0,
        cull_val: 0.0,
        texel_center: false,
        presort: false,
        cheap_shadow: None,
    }
}

#[test]
fn tile_boxes_hold_every_accepted_sample() {
    let mut r = Rng(0xDEAD_BEEF_1234_5678);
    let (mut inside, mut checked) = (0u64, 0u64);
    for case in 0..20_000 {
        let pc = r.next() & 1 == 1;
        let mut cfg = cfg();
        cfg.pixel_center = pc;
        let h = if pc { 0.5 } else { 0.0 };
        let (tx, ty) = ((r.next() % 20) as u32, (r.next() % 15) as u32);
        // A centre near the tile (or far away), a size from 1/100 pixel to the screen.
        let (cx, cy) = if case % 7 == 0 {
            ((r.f() - 0.5) * 1e5, (r.f() - 0.5) * 1e5)
        } else {
            ((tx * 32) as f64 + (r.f() - 0.25) * 64.0, (ty * 32) as f64 + (r.f() - 0.25) * 64.0)
        };
        let size = 10f64.powf(r.f() * 5.0 - 2.0);
        let nverts = if r.next().is_multiple_of(4) { 4 } else { 3 };
        let mut verts = [Vertex::default(); 4];
        for v in verts.iter_mut().take(nverts) {
            v.x = (cx + (r.f() - 0.5) * size) as f32;
            v.y = (cy + (r.f() - 0.5) * size) as f32;
            v.z = 0.5;
        }
        let p = Poly {
            isp: IspWord(0),
            tsp: TspWord(0),
            tcw: 0,
            verts,
            nverts,
            addr: 0,
            shadow: false,
            tsp1: TspWord(0),
            tcw1: 0,
            verts1: verts,
            odd: false,
        };
        let Some(s) = Setup::new(&p, &cfg) else { continue };
        let b = tile_box(&p, tx, ty, h);
        let (c0, c1, r0, r1) = (b & 0xFF, (b >> 8) & 0xFF, (b >> 16) & 0xFF, b >> 24);
        for row in 0..32u32 {
            for col in 0..32u32 {
                let x = (tx * 32 + col) as f64 + h;
                let y = (ty * 32 + row) as f64 + h;
                checked += 1;
                if s.inside(x, y) {
                    inside += 1;
                    assert!(
                        col >= c0 && col <= c1 && row >= r0 && row <= r1,
                        "case {case}: sample ({col}, {row}) of tile ({tx}, {ty}) is inside but the box is {c0}..={c1} x {r0}..={r1}: {:?}",
                        &p.verts[..nverts]
                    );
                }
            }
        }
    }
    eprintln!("{checked} samples, {inside} inside, all within their boxes");
}
