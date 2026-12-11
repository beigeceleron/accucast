//! The ISP's per-polygon setup as the chip computes it (fitted against the fixtures):
//! edge functions, the depth plane and the depth origins its samples step from, and
//! the per-sample edge test and depth that the shaders implement exactly
//! (`shaders/render.comp`, `shaders/isp_soft.comp`).

use crate::Config;
use crate::param::{Poly, Vertex};
use crate::tsp::{Shade, expo, floor_bits, pow2};

/// `a*x + b*y + c`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Plane {
    pub a: f64,
    pub b: f64,
    pub c: f64,
}

impl Plane {
    pub fn eval(&self, x: f64, y: f64) -> f64 {
        self.a * x + self.b * y + self.c
    }

    pub fn through(v: &[Vertex; 4], f: impl Fn(&Vertex) -> f64) -> Self {
        let (x0, y0, x1, y1, x2, y2) =
            (v[0].x as f64, v[0].y as f64, v[1].x as f64, v[1].y as f64, v[2].x as f64, v[2].y as f64);
        let (f0, f1, f2) = (f(&v[0]), f(&v[1]), f(&v[2]));
        let det = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
        if det == 0.0 {
            return Self { a: 0.0, b: 0.0, c: f0 };
        }
        let a = ((f1 - f0) * (y2 - y0) - (f2 - f0) * (y1 - y0)) / det;
        let b = ((f2 - f0) * (x1 - x0) - (f1 - f0) * (x2 - x0)) / det;
        Self { a, b, c: f0 - a * x0 - b * y0 }
    }
}

/// Rasterisation setup for one polygon.
pub struct Setup {
    pub edges: [Plane; 4],
    /// Top-left tie-break: include samples exactly on edge `i`.
    pub incl: [bool; 4],
    pub nedges: usize,
    pub z: Plane,
}

impl Setup {
    /// `None` if the polygon is culled.
    pub fn new(p: &Poly, cfg: &Config) -> Option<Self> {
        let v = &p.verts;
        let area = (v[1].x as f64 - v[0].x as f64) * (v[2].y as f64 - v[0].y as f64)
            - (v[2].x as f64 - v[0].x as f64) * (v[1].y as f64 - v[0].y as f64);
        // Small: culled unless the cross product's size is above FPU_CULL_VAL (its sign
        // ignored): one equal to it is culled, and a NaN value culls everything
        // (`cull_sweep`, `cull_val_*` on the console).
        let small = !(area.abs() > cfg.cull_val as f64);
        match p.isp.cull_mode() {
            1 if small => return None,
            2 if area < 0.0 || small => return None,
            3 if area > 0.0 || small => return None,
            _ => {}
        }
        if area == 0.0 {
            return None;
        }
        let sign = area.signum();
        let n = p.nverts;
        let mut edges = [Plane::default(); 4];
        let mut incl = [false; 4];
        for i in 0..n {
            let (a, b) = (&v[i], &v[(i + 1) % n]);
            let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
            // Positive inside for counter-clockwise-in-math (area > 0) order.
            // The ISP sets the edge up on its truncating FPU, in the same
            // form as the depth plane's e_i terms: c = ax*by - bx*ay.
            let e = Plane { a: tz(ay - by) * sign, b: tz(bx - ax) * sign, c: tz(tz(ax * by) - tz(bx * ay)) * sign };
            // Top edge: horizontal with interior below; left edge: interior to the right.
            incl[i] = (e.b > 0.0 && e.a == 0.0) || e.a > 0.0;
            edges[i] = e;
        }
        // An odd strip triangle reaches here with its first two vertices
        // already swapped (objlist.rs keeps the strip's winding), and the ISP
        // sets its depth plane up from them in that order, v[0], v[1], v[2],
        // the order the TSP planes use too. The other five orders were
        // measured to lose (`z_ruler`, `z_flat`, `tile_edges`, `z_extremes`):
        // the three-term sums round differently under each, which decides
        // depth ties between coplanar polygons.
        Some(Self { edges, incl, nedges: n, z: isp_plane(v) })
    }

    /// Whether the sample at (x, y) is inside every edge. Each edge
    /// function is evaluated as `(a*x + b*y) + c` with every step truncated
    /// to f32, so samples within a few thousandths of an edge fall on the
    /// side the chip's rounding puts them, not the exact one (`op_many`,
    /// `tri_order`: 9 edge pixels that the exact test got wrong). Exact
    /// edges, round-to-nearest, other term orders, a tile-relative
    /// evaluation and other forms of the constant all did worse or no
    /// better.
    pub fn inside(&self, x: f64, y: f64) -> bool {
        (0..self.nedges).all(|i| {
            let p = &self.edges[i];
            let e = tz(tz(tz(p.a * x) + tz(p.b * y)) + p.c);
            e > 0.0 || (e == 0.0 && self.incl[i])
        })
    }
}

/// Truncate `v` toward zero to a 24-bit significant mantissa: the setup
/// FPU's f32 result.
fn tz(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let e = expo(v);
    let s = pow2(23 - e);
    (v * s).trunc() / s
}

/// The ISP depth plane through the first three vertices (fitted against the
/// depth probes `z_probe`, `z_cmp*`, `z_slope`, `z_ruler*`, `z_flat*`): the
/// same edge-function setup as the TSP planes on an f32-format FPU that
/// truncates every product, difference, sum and quotient, with the
/// reciprocal of the area truncated too and the coefficients kept at full
/// precision. The gradient and area sums run (term 1 + term 2) + term 3, but
/// the constant's sum runs (term 1 + term 3) + term 2. The plane is anchored
/// at the screen origin, so the cancellation in its gradient sums makes
/// depth ramps far from the origin drift by tens of ulps, as they do on
/// hardware. Alternatives that lost: other vertex rotations and sum orders,
/// nearest/floor/ceil rounding, dividing by the area instead of multiplying
/// by its reciprocal, difference-form setups from one vertex, and a
/// higher-precision reciprocal.
fn isp_plane(vs: &[Vertex; 4]) -> Plane {
    let (x1, y1, a1) = (vs[0].x as f64, vs[0].y as f64, vs[0].z as f64);
    let (x2, y2, a2) = (vs[1].x as f64, vs[1].y as f64, vs[1].z as f64);
    let (x3, y3, a3) = (vs[2].x as f64, vs[2].y as f64, vs[2].z as f64);
    let e1 = tz(tz(x2 * y3) - tz(x3 * y2));
    let e2 = tz(tz(x3 * y1) - tz(x1 * y3));
    let e3 = tz(tz(x1 * y2) - tz(x2 * y1));
    let g = |p: f64, q: f64, z: f64| tz(tz(p - q) * z);
    let aa = tz(tz(g(y2, y3, a1) + g(y3, y1, a2)) + g(y1, y2, a3));
    let bb = tz(tz(g(x3, x2, a1) + g(x1, x3, a2)) + g(x2, x1, a3));
    let area = tz(tz(e1 + e2) + e3);
    let inv = tz(1.0 / area);
    let cc = tz(tz(tz(e1 * a1) + tz(e3 * a3)) + tz(e2 * a2));
    let m = |v: f64| crate::tsp::x86_nan(v * inv, &[v, inv]);
    Plane { a: tz(m(aa)), b: tz(m(bb)), c: tz(m(cc)) }
}

/// ISP depth at a pixel centre, as the chip steps it (`z_slope`, `z_ruler`,
/// `z_flat`): at each 32x32 tile's origin the value `c + a*(x0 + 1/2) +
/// b*(y0 + 1/2)` is floored to 20 mantissa bits; the per-pixel steps in x and
/// y are kept to 25 bits below that value's leading one, truncated toward
/// zero; the sum `s + qa*(x - x0) + qb*(y - y0)` is floored to 24 bits (an
/// f32). The tile origin's rounding is why a plane's depth differs from its
/// exact value by a tile-dependent amount of up to a few ulps. The compare
/// then looks at fewer bits still (see [`zkey`]). Widths other than these
/// lost in the fits, as did a half pixel in x only, floored or ceiled steps,
/// and a 25-bit tile-origin sum (which ties on `z_probe`'s last pixels).
pub fn isp_z(p: &Plane, x: f64, y: f64) -> f32 {
    let (xi, yi) = (x - 0.5, y - 0.5);
    let (x0, y0) = isp_origin(x, y);
    let (s, qa, qb) = isp_z_origin(p, x0, y0);
    floor_bits(s + qa * (xi - x0) + qb * (yi - y0), 24) as f32
}

/// The origin [`isp_z`] steps from for the sample at (x, y): the 32-aligned point
/// below (x - 1/2, y - 1/2), each coordinate truncated toward zero first (so with
/// pixel centres off, a tile's first column and row step from the tile before).
pub fn isp_origin(x: f64, y: f64) -> (f64, f64) {
    (((x - 0.5) as i64 & !31) as f64, ((y - 0.5) as i64 & !31) as f64)
}

/// The per-origin part of [`isp_z`]: the value at the origin floored to 20 bits,
/// and the x and y steps truncated to 25 bits below its leading one.
pub fn isp_z_origin(p: &Plane, x0: f64, y0: f64) -> (f64, f64, f64) {
    let s = floor_bits(p.c + p.a * (x0 + 0.5) + p.b * (y0 + 0.5), 20);
    let q = |v: f64| {
        let g = pow2(expo(s) - 25);
        crate::tsp::x86_nan((v / g).trunc() * g, &[v, g])
    };
    (s, q(p.a), q(p.b))
}

/// Depth as the ISP compares it: the low 5 mantissa bits are ignored, a
/// 19-bit compare (`z_probe`: a triangle 1-2 ulps above the background depth
/// passes GEQUAL but not GREATER, and GREATER needs about 32 ulps; `z_cmp`
/// reads the same threshold against an exact ruler at every depth scale).
pub fn zkey(z: f32) -> u32 {
    let b = z.to_bits() & !31;
    // Order-preserving key for negative values too.
    if b & 0x8000_0000 != 0 { !b } else { b | 0x8000_0000 }
}

/// A polygon's shading for both modifier-volume states.
pub struct PolyShade {
    pub vol0: Shade,
    /// Shading for modified samples: volume 1 of a two-volume polygon, or in
    /// cheap-shadow mode the polygon with its base and offset vertex colours
    /// scaled by `FPU_SHAD_SCALE` (`(c*scale) >> 8`, before interpolation;
    /// fitted against `cheap_shadow`. Only modulate textures are covered).
    pub modified: Option<Shade>,
}

impl PolyShade {
    pub fn new(p: &Poly, cfg: &Config) -> Self {
        let modified = p.shadow.then(|| match cfg.cheap_shadow {
            Some(scale) => {
                let mut q = p.clone();
                let f = |c: u32| {
                    let g = |v: u32| (v * scale) >> 8;
                    (c & 0xFF00_0000) | g((c >> 16) & 0xFF) << 16 | g((c >> 8) & 0xFF) << 8 | g(c & 0xFF)
                };
                for v in q.verts.iter_mut() {
                    v.base = f(v.base);
                    v.offset = f(v.offset);
                }
                Shade::new(&q)
            }
            None => Shade::new(&p.vol1()),
        });
        Self { vol0: Shade::new(p), modified }
    }
}
