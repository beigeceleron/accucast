//! The TSP's per-polygon setup as the chip computes it (fitted against the fixtures):
//! the colour, offset, 1/w, u/w and v/w planes, the mip constant K and the texture
//! word; the plane evaluation and reciprocal its samples use, which the shaders
//! implement exactly (`shaders/tsp_fx.glsl`, and in doubles `shaders/render.comp`);
//! the chip's measured tables; and the bit-level rounding helpers of both units.

use crate::isp::Plane;
use crate::param::{Poly, TspWord};

fn channel(c: u32, i: u32) -> f64 {
    ((c >> (i * 8)) & 0xFF) as f64
}

pub struct Shade {
    pub p: Poly,
    pub base: [Plane; 4],
    pub offset: [Plane; 4],
    /// The 1/w, u/w and v/w planes at TSP setup precision (see `hw_plane`).
    pub hz: Plane,
    pub hu: Plane,
    pub hv: Plane,
    pub tex: Option<Texture>,
}

impl Shade {
    /// The polygon's TSP setup. Only the planes its shading reads are set up (the rest
    /// stay zero): the colour planes with Gouraud shading, the offset planes when the
    /// offset colour is interpolated too, u/w and v/w with a texture, and 1/w for any
    /// of those or table fog.
    pub fn new(p: &Poly) -> Self {
        let (gouraud, texture) = (p.isp.gouraud(), p.isp.texture());
        let offset = gouraud && texture && p.isp.offset();
        let hz = gouraud || texture || matches!(p.tsp.fog_ctrl(), 0 | 3);
        // (What the planes share, worked out once: a polygon has up to eleven.)
        let geom = (gouraud || hz).then(|| PlaneGeom::new(&p.verts));
        let pl = |on: bool, f: &dyn Fn(&crate::param::Vertex) -> f64, c_last: bool| match &geom {
            Some(g) if on => g.plane(&p.verts, f, c_last),
            _ => Plane::default(),
        };
        Self {
            base: [0, 1, 2, 3].map(|i| pl(gouraud, &|v| channel(v.base, i) * v.z as f64, false)),
            offset: [0, 1, 2, 3].map(|i| pl(offset, &|v| channel(v.offset, i) * v.z as f64, false)),
            hz: pl(hz, &|v| v.z as f64, true),
            hu: pl(texture, &|v| v.u as f64 * v.z as f64, false),
            hv: pl(texture, &|v| v.v as f64 * v.z as f64, false),
            tex: texture.then(|| Texture::new(p.tcw, p.tsp)),
            p: p.clone(),
        }
    }

    /// Only the 1/w, u/w and v/w planes, at TSP setup precision (as [`Shade::new`] sets
    /// them up for a textured polygon): what the render-time count's mip levels need.
    pub fn tex_planes(verts: &[crate::param::Vertex; 4]) -> [Plane; 3] {
        let g = PlaneGeom::new(verts);
        [
            g.plane(verts, &|v| v.z as f64, true),
            g.plane(verts, &|v| v.u as f64 * v.z as f64, false),
            g.plane(verts, &|v| v.v as f64 * v.z as f64, false),
        ]
    }

    /// The per-polygon part of the TSP's mip level: K, the larger
    /// texel-space length times the D adjust ([`mip_k`]).
    pub fn mip_k(&self, t: &Texture) -> f64 {
        let dcalc = self.p.isp.0 & (1 << 20) != 0;
        mip_k(&self.hz, &self.hu, &self.hv, t.w as f64, t.h as f64, self.p.tsp.0, dcalc.then(|| (self.p.verts[0].x as f64, self.p.verts[0].y as f64)))
    }
}

/// K: the larger texel-space length of the u/w, v/w and 1/w planes' derivatives
/// (`a*r - p*c` over the screen; the 1/w^2 comes per pixel), times the D adjust. With
/// Dcalc Ctrl (ISP/TSP word bit 20) the derivatives are taken at the polygon's first
/// vertex `at` (`a*(pX'+qY'+r) - p*(aX'+bY'+c)`, manual 3.4.7.1) instead of at the
/// screen origin, where the planes are anchored: `dcalc_persp` on the console, with the
/// first vertex as the polygon holds it (a strip's odd triangle: strip vertex t+1; t
/// measured far worse).
pub fn mip_k(z: &Plane, u: &Plane, v: &Plane, su: f64, sv: f64, tsp: u32, at: Option<(f64, f64)>) -> f64 {
    let (zc, uc, vc) = match at {
        Some((x, y)) => (z.eval(x, y), u.eval(x, y), v.eval(x, y)),
        None => (z.c, u.c, v.c),
    };
    let ux = (u.a * zc - z.a * uc) * su;
    let uy = (u.b * zc - z.b * uc) * su;
    let vx = (v.a * zc - z.a * vc) * sv;
    let vy = (v.b * zc - z.b * vc) * sv;
    let len = |p: f64, q: f64| {
        let (p, q) = (p.abs(), q.abs());
        // sqrt(2) - 1 rounded up to 12 bits (mip_stage admits 0.41422..0.41455).
        let kk = 1697.0 / 4096.0;
        p.max(q) + kk * p.min(q)
    };
    // D adjust (TSP bits 11:8) multiplies D in quarter steps: 4 = 1.0.
    len(ux, vx).max(len(uy, vy)) * ((tsp >> 8) & 15) as f64 / 4.0
}

/// The bump unit's sine of the elevation S, in 1/256 (measured, `bump_trig`).
#[rustfmt::skip]
pub const BUMP_SIN: [u8; 256] = [
    0, 2, 4, 6, 8, 10, 12, 14, 15, 17, 19, 21, 23, 25, 27, 29,
    29, 31, 33, 35, 37, 39, 41, 42, 43, 45, 47, 49, 50, 52, 54, 56,
    56, 58, 60, 62, 63, 65, 67, 69, 69, 71, 73, 74, 76, 78, 79, 81,
    81, 83, 85, 86, 88, 90, 91, 93, 93, 95, 96, 98, 99, 101, 102, 104,
    104, 106, 107, 109, 110, 112, 113, 115, 115, 117, 118, 120, 121, 122, 124, 125,
    125, 127, 128, 130, 131, 132, 134, 135, 135, 137, 138, 139, 140, 142, 143, 144,
    144, 146, 147, 148, 149, 151, 152, 153, 153, 154, 156, 157, 158, 159, 160, 161,
    161, 163, 164, 165, 166, 167, 168, 169, 169, 170, 171, 172, 173, 174, 175, 176,
    177, 178, 179, 180, 181, 182, 183, 184, 186, 187, 188, 189, 190, 191, 192, 193,
    194, 195, 196, 197, 198, 199, 200, 200, 202, 203, 204, 205, 205, 206, 207, 208,
    209, 210, 211, 212, 212, 213, 214, 215, 216, 217, 218, 218, 219, 220, 220, 221,
    222, 223, 224, 224, 225, 226, 226, 227, 228, 229, 229, 230, 230, 231, 231, 232,
    233, 234, 234, 235, 235, 236, 236, 237, 238, 239, 239, 240, 240, 240, 241, 241,
    242, 243, 243, 244, 244, 244, 245, 245, 246, 247, 247, 247, 247, 248, 248, 248,
    249, 250, 250, 250, 250, 251, 251, 251, 252, 252, 253, 253, 253, 253, 253, 253,
    254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
];

/// The bump unit's cosine of the elevation S, in 1/256 (measured,
/// `bump_trig`; entry 255 is 0, 1 or 2, which no K3 can tell apart).
#[rustfmt::skip]
pub const BUMP_COS: [u8; 256] = [
    255, 255, 255, 255, 255, 255, 255, 255, 254, 254, 254, 254, 254, 254, 254, 254,
    252, 252, 252, 252, 252, 252, 252, 251, 250, 250, 250, 250, 249, 249, 249, 249,
    247, 247, 247, 247, 246, 246, 246, 246, 244, 244, 244, 243, 243, 243, 242, 242,
    240, 240, 240, 239, 239, 239, 238, 238, 236, 236, 235, 235, 234, 234, 233, 233,
    231, 231, 230, 230, 229, 229, 228, 228, 226, 226, 225, 225, 224, 223, 223, 222,
    220, 220, 219, 219, 218, 217, 217, 216, 214, 214, 213, 212, 211, 211, 210, 209,
    207, 207, 206, 205, 204, 204, 203, 202, 200, 199, 199, 198, 197, 196, 195, 194,
    192, 192, 191, 190, 189, 188, 187, 186, 184, 183, 182, 181, 180, 179, 178, 177,
    176, 175, 174, 173, 172, 171, 170, 169, 169, 168, 167, 166, 165, 164, 163, 162,
    161, 160, 159, 158, 157, 156, 155, 153, 153, 152, 151, 150, 148, 147, 146, 145,
    144, 143, 142, 141, 139, 138, 137, 136, 135, 134, 133, 131, 130, 129, 127, 126,
    125, 124, 123, 121, 120, 119, 117, 116, 115, 114, 112, 111, 109, 108, 106, 105,
    104, 103, 101, 100, 98, 97, 95, 94, 93, 92, 90, 89, 87, 85, 84, 82,
    81, 80, 78, 77, 75, 73, 72, 70, 69, 68, 66, 64, 62, 61, 59, 57,
    56, 55, 53, 51, 49, 48, 46, 44, 43, 41, 40, 38, 36, 34, 32, 30,
    29, 28, 26, 24, 22, 20, 18, 16, 15, 13, 11, 9, 7, 5, 3, 0,
];

/// A plane through the polygon's first three vertices as the TSP setup FPU
/// computes it (fitted against the uv_* probes): edge-function form on an
/// f32-format FPU whose results are truncated,
///   e_i = x_j*y_k - x_k*y_j,  D = e1 + e2 + e3,
///   a = sum((y_j - y_k) * p_i) / D,  b = sum((x_k - x_j) * p_i) / D,
///   c = sum(e_i * p_i) / D,
/// each division a multiply by the truncated 1/D, then every coefficient
/// truncated to a 16-bit mantissa. The plane is anchored at the screen
/// origin. The 1/w plane (`c_last`) sums its constant as (e1*p1 + e3*p3) +
/// e2*p2, like the ISP depth plane (the same setup unit); the u/w, v/w and
/// colour planes keep (e1*p1 + e2*p2) + e3*p3 (every other order measured
/// worse on `uv_eval`, `uv_grid` and `uv_ruler`).
#[cfg(test)]
fn hw_plane(vs: &[crate::param::Vertex; 4], f: &dyn Fn(&crate::param::Vertex) -> f64, c_last: bool) -> Plane {
    PlaneGeom::new(vs).plane(vs, f, c_last)
}

/// The part of [`hw_plane`]'s arithmetic that only the vertices' positions enter: the
/// edge functions, the coordinate differences and the truncated 1/D. The same for every
/// plane of a polygon.
struct PlaneGeom {
    e: [f64; 3],
    dy: [f64; 3],
    dx: [f64; 3],
    inv: f64,
}

impl PlaneGeom {
    fn new(vs: &[crate::param::Vertex; 4]) -> Self {
        let r = rz;
        let (x1, y1) = (vs[0].x as f64, vs[0].y as f64);
        let (x2, y2) = (vs[1].x as f64, vs[1].y as f64);
        let (x3, y3) = (vs[2].x as f64, vs[2].y as f64);
        let e1 = r(r(x2 * y3) - r(x3 * y2));
        let e2 = r(r(x3 * y1) - r(x1 * y3));
        let e3 = r(r(x1 * y2) - r(x2 * y1));
        let d = r(r(e1 + e2) + e3);
        Self { e: [e1, e2, e3], dy: [r(y2 - y3), r(y3 - y1), r(y1 - y2)], dx: [r(x3 - x2), r(x1 - x3), r(x2 - x1)], inv: r(1.0 / d) }
    }

    /// The plane of `f` over the vertices ([`hw_plane`]).
    fn plane(&self, vs: &[crate::param::Vertex; 4], f: &dyn Fn(&crate::param::Vertex) -> f64, c_last: bool) -> Plane {
        let r = rz;
        // The vertex products u*z, v*z round toward -inf (uv_wrap's negative
        // coordinates); everything after truncates.
        let vr = |x: f64| floor_bits(x, 24);
        let (a1, a2, a3) = (vr(f(&vs[0])), vr(f(&vs[1])), vr(f(&vs[2])));
        let [e1, e2, e3] = self.e;
        let sum3 = |p: f64, q: f64, s: f64| r(r(p + q) + s);
        let aa = sum3(r(self.dy[0] * a1), r(self.dy[1] * a2), r(self.dy[2] * a3));
        let bb = sum3(r(self.dx[0] * a1), r(self.dx[1] * a2), r(self.dx[2] * a3));
        let (c1, c2, c3) = (r(e1 * a1), r(e2 * a2), r(e3 * a3));
        let cc = if c_last { r(r(c1 + c3) + c2) } else { sum3(c1, c2, c3) };
        let m = |v: f64| x86_nan(v * self.inv, &[v, self.inv]);
        Plane { a: t15(r(m(aa))), b: t15(r(m(bb))), c: t15(r(m(cc))) }
    }
}

/// [`hw_plane`] as it was before the planes shared [`PlaneGeom`]: what the split must
/// equal bit for bit.
#[cfg(test)]
fn hw_plane_whole(vs: &[crate::param::Vertex; 4], f: &dyn Fn(&crate::param::Vertex) -> f64, c_last: bool) -> Plane {
    let r = rz;
    // The vertex products u*z, v*z round toward -inf (uv_wrap's negative
    // coordinates); everything after truncates.
    let vr = |x: f64| floor_bits(x, 24);
    let (x1, y1, a1) = (vs[0].x as f64, vs[0].y as f64, vr(f(&vs[0])));
    let (x2, y2, a2) = (vs[1].x as f64, vs[1].y as f64, vr(f(&vs[1])));
    let (x3, y3, a3) = (vs[2].x as f64, vs[2].y as f64, vr(f(&vs[2])));
    let e1 = r(r(x2 * y3) - r(x3 * y2));
    let e2 = r(r(x3 * y1) - r(x1 * y3));
    let e3 = r(r(x1 * y2) - r(x2 * y1));
    let sum3 = |p: f64, q: f64, s: f64| r(r(p + q) + s);
    let aa = sum3(r(r(y2 - y3) * a1), r(r(y3 - y1) * a2), r(r(y1 - y2) * a3));
    let bb = sum3(r(r(x3 - x2) * a1), r(r(x1 - x3) * a2), r(r(x2 - x1) * a3));
    let (c1, c2, c3) = (r(e1 * a1), r(e2 * a2), r(e3 * a3));
    let cc = if c_last { r(r(c1 + c3) + c2) } else { sum3(c1, c2, c3) };
    let d = sum3(e1, e2, e3);
    let inv = r(1.0 / d);
    let m = |v: f64| x86_nan(v * inv, &[v, inv]);
    Plane { a: t15(r(m(aa))), b: t15(r(m(bb))), c: t15(r(m(cc))) }
}


/// A TSP plane at pixel (x, y) of a span that starts at x0 (the first of
/// the polygon's consecutive pixels in its 32-pixel tile row). The TSP
/// works in fixed point aligned to the plane's constant: with g the lsb of
/// a 22-bit mantissa at c's exponent,
///   start = floor_g(a*x0) + (b*y + c),   value = start + (x - x0) * floor_g(a),
/// so the row constant is exact, the span's first pixel loses under one g
/// and every further pixel adds a truncated step: the error grows along the
/// span (up to 31 steps) and starts again at each span, as in VideoLogic's
/// Series 1 simulator, which iterates within a span (texas.c, copyright
/// 1995-2022 Imagination Technologies, MIT licence: see NOTICE). A -0
/// coefficient behaves as the smallest negative number: its product and
/// its step floor to -g, and a -0 b pulls the row constant down by less
/// than any step.
///
/// Measured with the `uv_eval` probe (the step, to the bit, from the three
/// strips with b = 0) and fitted with uvsearch over all uv_* probes, where
/// the width, the reference exponent and the span start are each sharp
/// optima; `uv_eval` and `uv_recip` come out bit-exact.
pub fn ev_hw(p: &Plane, x: f64, y: f64, x0: f64) -> f64 {
    let nz = |v: f64| v == 0.0 && v.is_sign_negative();
    if p.c == 0.0 {
        // No constant to align to: f32 sums and an exact step.
        return floor_bits(floor_bits(p.a * x0, 24) + floor_bits(p.b * y, 24), 24) + (x - x0) * p.a;
    }
    let g = pow2(expo(p.c) - 21);
    let q = |v: f64| if nz(v) { -g } else { (v / g).floor() * g };
    let rowc = p.b * y + p.c - if nz(p.b) { g / 256.0 } else { 0.0 };
    q(p.a * x0) + rowc + (x - x0) * q(p.a)
}

/// `r`, the result of an operation on `ins`, with x86 SSE's bits for a NaN the operation
/// made itself (0 * inf, inf - inf, 0 / 0): the negative default NaN. AArch64's default
/// NaN is positive; the model (and the shaders that carry its NaNs on, d64.glsl) follows
/// x86, against which the fixtures were fitted (`z_extremes`: a NaN depth's sign decides
/// its compare). A NaN passed on from an input is already the same on both.
#[inline]
pub(crate) fn x86_nan(r: f64, ins: &[f64]) -> f64 {
    if r.is_nan() && !ins.iter().any(|v| v.is_nan()) { f64::from_bits(0xFFF8_0000_0000_0000) } else { r }
}

/// Round `x` to f32 toward zero (the TSP FPU truncates results).
pub(crate) fn rz(x: f64) -> f64 {
    let f = x as f32;
    if f != 0.0 && (f as f64).abs() > x.abs() {
        f32::from_bits(f.to_bits() - 1) as f64
    } else {
        f as f64
    }
}

/// The TSP's per-pixel reciprocal of a value with a 16-bit mantissa m
/// (32768..65535): a 512-entry table on the top nine bits below the leading
/// one, interpolated linearly over the low six,
///   r = ((T*64 - 1 - S*lo) >> 7), capped at 65535,
/// with T = floor(2^32 / (m & !63)) + 1 in half units and S the slope in
/// 1/128. The result is r * 2^-16 over the value's power of two: within
/// one of the truncated quotient (above it 10% of the time, below 3%), and
/// 65535 for a power of two. Read out of the hardware with the `uv_recip`
/// probe: all 30,719 mantissas it visits are reproduced. The slopes are
/// the chip's ROM as measured; no closed form was found.
pub fn tsp_recip(z: f64) -> f64 {
    if z == 0.0 || !z.is_finite() {
        return 1.0 / z;
    }
    let e = expo(z);
    let m = (z.abs() / pow2(e - 15)) as u64;
    let (t, lo) = ((1u64 << 32) / (m & !63) + 1, m & 63);
    let r = ((t * 64 - 1 - RECIP_SLOPE[((m - 32768) >> 6) as usize] as u64 * lo) >> 7).min(65535);
    (r as f64 * pow2(-16 - e)).copysign(z)
}

/// Interpolation slopes of [`tsp_recip`], in 1/128 per mantissa step
/// (measured, `uv_recip`).
#[rustfmt::skip]
pub const RECIP_SLOPE: [u8; 512] = [
    255, 255, 254, 254, 252, 252, 250, 250, 249, 247, 247, 246, 245, 244, 243, 242,
    242, 240, 239, 239, 238, 236, 236, 235, 235, 232, 232, 232, 230, 229, 229, 229,
    227, 226, 226, 225, 224, 223, 223, 221, 221, 220, 220, 218, 218, 216, 216, 215,
    215, 214, 212, 212, 212, 210, 209, 209, 208, 207, 207, 206, 206, 205, 204, 204,
    203, 202, 202, 200, 199, 199, 199, 198, 197, 197, 196, 196, 194, 192, 192, 192,
    192, 191, 190, 190, 189, 189, 189, 187, 187, 187, 186, 185, 185, 183, 183, 183,
    182, 182, 181, 180, 180, 180, 178, 178, 177, 177, 176, 175, 176, 174, 175, 173,
    173, 173, 172, 171, 171, 171, 170, 169, 168, 168, 167, 167, 167, 166, 166, 165,
    164, 164, 163, 163, 163, 162, 161, 161, 161, 160, 159, 158, 158, 159, 157, 157,
    157, 156, 156, 155, 155, 155, 153, 154, 153, 152, 152, 151, 151, 151, 150, 150,
    149, 148, 149, 148, 147, 147, 146, 146, 146, 145, 145, 145, 144, 144, 143, 142,
    142, 142, 142, 141, 141, 141, 140, 140, 139, 139, 138, 137, 137, 138, 136, 136,
    136, 135, 136, 135, 135, 134, 134, 133, 134, 132, 133, 132, 132, 131, 131, 131,
    130, 128, 127, 131, 128, 126, 127, 128, 127, 127, 126, 126, 126, 125, 124, 125,
    124, 124, 124, 124, 123, 123, 123, 122, 122, 122, 122, 120, 120, 120, 120, 120,
    119, 118, 118, 118, 118, 118, 118, 117, 117, 117, 116, 115, 115, 116, 115, 115,
    115, 114, 114, 114, 113, 114, 112, 113, 112, 112, 112, 111, 112, 110, 110, 110,
    110, 109, 110, 109, 109, 108, 108, 108, 108, 107, 106, 107, 107, 106, 106, 107,
    106, 105, 104, 104, 104, 105, 104, 104, 103, 102, 103, 103, 103, 102, 102, 102,
    102, 101, 102, 102, 101, 100, 99, 99, 99, 100, 99, 99, 99, 98, 99, 98,
    97, 97, 98, 96, 96, 96, 96, 96, 96, 95, 95, 95, 94, 94, 94, 95,
    94, 94, 93, 93, 93, 92, 92, 92, 93, 92, 92, 92, 91, 91, 91, 91,
    91, 90, 90, 90, 90, 90, 89, 90, 89, 89, 88, 88, 88, 87, 87, 87,
    88, 87, 88, 86, 87, 87, 86, 86, 87, 86, 86, 85, 85, 84, 84, 84,
    84, 84, 84, 84, 84, 83, 84, 83, 83, 83, 82, 82, 82, 82, 82, 82,
    82, 81, 81, 82, 80, 81, 80, 80, 80, 80, 80, 80, 79, 80, 79, 79,
    79, 78, 79, 78, 78, 79, 78, 78, 77, 76, 77, 77, 77, 76, 76, 76,
    75, 76, 76, 75, 75, 75, 74, 75, 75, 75, 74, 75, 74, 74, 75, 73,
    74, 73, 73, 73, 74, 72, 72, 73, 72, 72, 72, 72, 72, 72, 72, 71,
    72, 71, 71, 71, 71, 70, 70, 70, 71, 69, 70, 69, 69, 70, 69, 69,
    70, 68, 68, 69, 69, 68, 68, 69, 67, 67, 67, 68, 67, 66, 67, 67,
    67, 67, 67, 66, 67, 66, 66, 66, 66, 66, 66, 64, 66, 64, 64, 64,
];

/// `2f64.powi(n)`, exactly (powi is a loop, and the setup arithmetic calls it for every
/// truncation): built from its bits where the result is normal. Outside that, what powi's
/// repeated squaring gives: infinity above, 2^-1023 as the reciprocal of 2^1023, and 0
/// below it, where the power it takes the reciprocal of has overflowed (not the
/// denormal that 2^n is).
#[inline]
pub fn pow2(n: i32) -> f64 {
    if (-1022..=1023).contains(&n) {
        f64::from_bits(((n + 1023) as u64) << 52)
    } else if n > 1023 {
        f64::INFINITY
    } else if n == -1023 {
        f64::from_bits(1 << 51)
    } else {
        0.0
    }
}

/// The binary exponent of a normal `x`: 2^e <= |x| < 2^(e+1).
pub fn expo(x: f64) -> i32 {
    ((x.to_bits() >> 52) & 0x7FF) as i32 - 1023
}

/// Truncate `x` toward zero to `p` significant bits.
pub fn trunc_bits(x: f64, p: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let s = pow2(p - 1 - expo(x));
    (x * s).trunc() / s
}

/// Round `x` toward -inf to `p` significant bits.
pub fn floor_bits(x: f64, p: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let s = pow2(p - 1 - expo(x));
    (x * s).floor() / s
}

/// Truncate an f32-valued `x` to 15 mantissa bits.
fn t15(x: f64) -> f64 {
    f32::from_bits((x as f32).to_bits() & !0xFF) as f64
}

/// Decoded texture control word + size bits of the TSP word.
#[derive(Debug, Clone, Copy)]
pub struct Texture {
    pub addr: u32,
    pub fmt: u32,
    pub mipmap: bool,
    pub vq: bool,
    pub twiddled: bool,
    pub stride_sel: bool,
    pub pal_sel: u32,
    pub w: u32,
    pub h: u32,
}

impl Texture {
    pub fn new(tcw: u32, tsp: TspWord) -> Self {
        let fmt = (tcw >> 27) & 7;
        let paletted = fmt == 5 || fmt == 6;
        Self {
            addr: (tcw & 0x1F_FFFF) << 3,
            fmt,
            mipmap: tcw & (1 << 31) != 0,
            vq: tcw & (1 << 30) != 0,
            twiddled: paletted || tcw & (1 << 26) == 0,
            stride_sel: !paletted && tcw & (1 << 25) != 0,
            pal_sel: (tcw >> 21) & 0x3F,
            w: 8 << ((tsp.0 >> 3) & 7),
            h: 8 << (tsp.0 & 7),
        }
    }

    /// Mipmapping only applies to twiddled square textures.
    pub fn has_mips(&self) -> bool {
        self.mipmap && self.twiddled
    }
}

#[cfg(test)]
mod tests {
    use super::pow2;

    /// The planes' shared part ([`super::PlaneGeom`]) changes no bit of any plane: random
    /// and awkward vertices (repeated, zero, huge, not finite), every kind of attribute.
    /// (A NaN is a NaN: which of two NaN operands' signs the host's multiply or add hands
    /// on is the compiler's choice of operand order, in either form.)
    #[test]
    fn shared_geometry_is_the_whole_setup() {
        use crate::param::Vertex;
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let coord = |r: u64| -> f32 {
            match r % 16 {
                0 => 0.0,
                1 => f32::from_bits((r >> 8) as u32),
                2 => -0.0,
                3 => 1.0e30,
                4 => f32::INFINITY,
                5 => f32::NAN,
                6 => 320.0,
                _ => ((r >> 8) % 1_000_000) as f32 / 1024.0 - 200.0,
            }
        };
        for round in 0..400_000 {
            let mut vs = [Vertex::default(); 4];
            for v in vs.iter_mut() {
                (v.x, v.y, v.z) = (coord(next()), coord(next()), coord(next()).abs());
                (v.u, v.v) = (coord(next()), coord(next()));
                (v.base, v.offset) = (next() as u32, next() as u32);
            }
            if round % 5 == 0 {
                vs[1] = vs[0];
            }
            let fs: [(&dyn Fn(&Vertex) -> f64, bool); 4] =
                [(&|v| v.z as f64, true), (&|v| v.u as f64 * v.z as f64, false), (&|v| v.v as f64 * v.z as f64, false), (&|v| super::channel(v.base, 2) * v.z as f64, false)];
            for (f, c_last) in fs {
                let (a, b) = (super::hw_plane(&vs, f, c_last), super::hw_plane_whole(&vs, f, c_last));
                let bits = |v: f64| if v.is_nan() { u64::MAX } else { v.to_bits() };
                assert_eq!([bits(a.a), bits(a.b), bits(a.c)], [bits(b.a), bits(b.b), bits(b.c)], "{vs:?}");
            }
        }
    }

    /// `pow2` is `2f64.powi(n)` bit for bit, also where the result is not normal.
    #[test]
    fn pow2_is_powi() {
        for n in (-3000..=3000).chain([i32::MIN, i32::MIN + 1, -100_000, 100_000, i32::MAX]) {
            // The exponent through a black box: the library's powi, not a folded constant.
            let want = 2f64.powi(std::hint::black_box(n));
            assert_eq!(pow2(n).to_bits(), want.to_bits(), "2^{n}");
        }
    }
}
