//! Automated search over the TSP texture-coordinate arithmetic.
//!
//! ```sh
//! cargo run --release -p accucast-hil --example uvsearch -- <data-dir> [restarts] [seed]
//! cargo run --release -p accucast-hil --example uvsearch -- <data-dir> eval '<params>'
//! cargo run --release -p accucast-hil --example uvsearch -- <data-dir> pareto   # never regress a fixture
//! cargo run --release -p accucast-hil --example uvsearch -- <data-dir> grid     # per-pixel stage, exhaustive
//! cargo run --release -p accucast-hil --example uvsearch -- <data-dir> evgrid   # plane evaluation, exhaustive
//! cargo run --release -p accucast-hil --example uvsearch -- <data-dir> setupgrid  # setup formulas, exhaustive
//! ```
//!
//! `<data-dir>` holds `<fixture>.bin` files made by `hil/tools/uvfit/tobin.py`
//! (all are loaded; set UVFIX=a,b,... to pick some, e.g. to hold others out). A model is a list of
//! choices ("slots"): how each step of the plane setup and of the per-pixel
//! evaluation rounds (toward zero, floor, ceiling, nearest-even, exact, or
//! ones'-complement negatives) and at how many significant bits. A model is
//! scored by how many hardware texel choices it gets wrong across all
//! loaded fixtures (set UVDEBUG=1 to list every miss on stderr). The search runs coordinate descent (one slot at a time, keep
//! the best option, repeat until nothing improves) from the committed model
//! and from random starts, one start per thread.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

// ---------------------------------------------------------------- data

struct Sample {
    x: f64,
    y: f64,
    hu: u16,
    hv: u16,
    /// Exact u*su - off and v*sv - off (for UVDEBUG only).
    ue: f64,
    ve: f64,
}

struct Tri {
    /// The polygon's first three vertices (x, y, z, u, v): the planes are
    /// set up from these, for quads (sprites) too.
    v: [[f64; 5]; 3],
    /// Hardware index along u is floor(u*su - off) mod su: the texel for
    /// point sampling, texel*32 + 5-bit fraction for bilinear.
    su: f64,
    sv: f64,
    off: f64,
    /// Index units per texel (32 for bilinear, else 1).
    sub: f64,
    s: Vec<Sample>,
}

struct Fixture {
    name: String,
    tris: Vec<Tri>,
}

/// Every `<name>.bin` in `dir` (all of them, or those named in the
/// comma-separated UVFIX environment variable), in name order. Reads both
/// tobin.py formats: b"UVB2" and the original 256x256 point-sampled one.
fn load(dir: &str) -> Vec<Fixture> {
    let only: Option<Vec<String>> = std::env::var("UVFIX").ok().map(|v| v.split(',').map(str::to_string).collect());
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("data dir")
        .filter_map(|e| e.ok()?.file_name().into_string().ok()?.strip_suffix(".bin").map(str::to_string))
        .filter(|n| only.as_ref().map_or(true, |o| o.contains(n)))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let b = std::fs::read(format!("{dir}/{name}.bin")).unwrap();
            let v2 = b.starts_with(b"UVB2");
            let mut o = if v2 { 4 } else { 0 };
            let u32_ = |o: &mut usize| {
                let v = u32::from_le_bytes(b[*o..*o + 4].try_into().unwrap());
                *o += 4;
                v
            };
            let f32_ = |o: &mut usize| {
                let v = f32::from_le_bytes(b[*o..*o + 4].try_into().unwrap());
                *o += 4;
                v as f64
            };
            let n = u32_(&mut o);
            let mut tris = Vec::new();
            for _ in 0..n {
                let nv = if v2 { u32_(&mut o) } else { 3 };
                let mut v = [[0.0; 5]; 3];
                for k in 0..nv as usize {
                    for c in 0..5 {
                        let x = f32_(&mut o);
                        if k < 3 {
                            v[k][c] = x;
                        }
                    }
                }
                let (su, sv, off) =
                    if v2 { (u32_(&mut o) as f64, u32_(&mut o) as f64, f32_(&mut o)) } else { (256.0, 256.0, 0.0) };
                let ns = u32_(&mut o);
                let mut s = Vec::with_capacity(ns as usize);
                for _ in 0..ns {
                    let x = f32_(&mut o);
                    let y = f32_(&mut o);
                    let f64_ = |o: usize| f64::from_le_bytes(b[o..o + 8].try_into().unwrap());
                    let (ue, ve) = (f64_(o), f64_(o + 8));
                    o += 16;
                    let (hu, hv) = if v2 {
                        let r = (u16::from_le_bytes([b[o], b[o + 1]]), u16::from_le_bytes([b[o + 2], b[o + 3]]));
                        o += 4;
                        r
                    } else {
                        o += 2;
                        (b[o - 2] as u16, b[o - 1] as u16)
                    };
                    s.push(Sample { x, y, hu, hv, ue, ve });
                }
                let sub = if off != 0.0 { 32.0 } else { 1.0 };
                tris.push(Tri { v, su, sv, off, sub, s });
            }
            Fixture { name, tris }
        })
        .collect()
}

// ---------------------------------------------------------------- rounding

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Toward zero.
    Z,
    /// Toward -inf.
    D,
    /// Toward +inf.
    U,
    /// Nearest, ties to even.
    N,
    /// No rounding.
    X,
    /// Ones'-complement negatives: magnitude truncated, negative results one
    /// lsb more negative even when exact.
    O,
}

const MODES: [Mode; 6] = [Mode::Z, Mode::D, Mode::U, Mode::N, Mode::X, Mode::O];
const PRECS: [u8; 8] = [15, 16, 17, 18, 20, 22, 24, 26];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct R {
    m: Mode,
    p: u8,
}

fn exponent(x: f64) -> i32 {
    ((x.abs().to_bits() >> 52) & 0x7FF) as i32 - 1023
}

/// Round `x` to `r.p` significant bits.
fn round(x: f64, r: R) -> f64 {
    if r.m == Mode::X || x == 0.0 || !x.is_finite() {
        return x;
    }
    let s = 2f64.powi(r.p as i32 - 1 - exponent(x));
    let m = x * s;
    let q = match r.m {
        Mode::Z => m.trunc(),
        Mode::D => m.floor(),
        Mode::U => m.ceil(),
        Mode::N => {
            let f = m.floor();
            let d = m - f;
            if d > 0.5 || (d == 0.5 && f % 2.0 != 0.0) { f + 1.0 } else { f }
        }
        Mode::O => {
            if m < 0.0 {
                m.trunc() - 1.0
            } else {
                m.trunc()
            }
        }
        Mode::X => m,
    };
    q / s
}

/// `x` on the absolute grid of 2^-p, rounded with mode `r.m`.
fn fixed(x: f64, r: R) -> f64 {
    let s = 2f64.powi(r.p as i32);
    let m = x * s;
    (match r.m {
        Mode::Z => m.trunc(),
        Mode::D => m.floor(),
        Mode::U => m.ceil(),
        Mode::N => m.round_ties_even(),
        Mode::O => m.floor(),
        Mode::X => m,
    }) / s
}

/// The next value toward -inf on the `p`-bit grid.
fn step_down(x: f64, p: u8) -> f64 {
    round(x - x.abs() * 2f64.powi(-(p as i32) - 8), R { m: Mode::D, p })
}

// ---------------------------------------------------------------- model

/// Slots, in order: rounding of each setup step and of the per-pixel path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Model {
    /// u*z (v*z) at the vertices.
    vtx: R,
    /// x*y products of the edge functions.
    eprod: R,
    /// Edge function difference.
    esub: R,
    /// Vertex coordinate differences (y_j - y_k), (x_k - x_j).
    dsub: R,
    /// Gradient products (y_j - y_k) * p_i.
    gprod: R,
    /// Gradient sums.
    gsum: R,
    /// Constant-term products e_i * p_i.
    cprod: R,
    /// Constant-term sum and the area sum.
    csum: R,
    /// Reciprocal of the area.
    rec: R,
    /// Exact-reciprocal bias: 0 none, 1 one step below when exact and the
    /// area is positive, 2 magnitude one step below when exact, 3 one step
    /// more negative when exact and the area is negative.
    rbias: u8,
    /// Coefficient = sum * reciprocal.
    mul: R,
    /// Final cut of a and b (u/v planes).
    cut_ab: R,
    /// Final cut of c (u/v planes).
    cut_c: R,
    /// Final cut of the 1/w plane's coefficients.
    zcut: R,
    /// Per-pixel plane evaluation.
    ev: R,
    /// Per-pixel 1/(1/w) (X = divide directly).
    w: R,
    /// Per-pixel u = n * w (or n / z).
    out: R,
    /// A -0 gradient in a u/v plane pulls the value slightly down.
    negz: bool,
    /// Summation order of the three-term sums (0: (p+q)+s, 1: (q+s)+p, 2: (p+s)+q).
    order: u8,
    /// Where the planes are anchored: 0 screen origin; 1 set up in
    /// coordinates relative to the pixel's 32x32 tile; 2 set up at the
    /// origin, then c moved to the tile origin (f32, truncated) before the
    /// cut; 3 set up relative to the polygon's first vertex.
    anchor: u8,
    /// Fixed-point stage before the texel index: the coordinate (u, or
    /// u*size when `fix_texel`) rounded to a grid of 2^-p with mode m
    /// (X = none).
    fix: R,
    fix_texel: bool,
    /// Per-pixel 1/w cut before the reciprocal (Series 1's simulator
    /// truncates the denominator's mantissa first).
    zpre: R,
    /// Per-pixel u/w, v/w cut before the multiply.
    upre: R,
    /// Block floating point, as the Series 1 driver packs its planes: 0
    /// each coefficient cut on its own; 1 a, b, c of a plane share the
    /// exponent of the largest; 2 the u and v planes share one exponent
    /// (the 1/w plane its own).
    share: u8,
    /// With a shared exponent, c counts as c * 2^-cshift (Series 1 scales
    /// c by 1/1023 "to keep the coefficients in a similar range").
    cshift: u8,
    /// Planes left as the adjoint sums, not divided by the area (the
    /// ratio u/w does not need it).
    nodiv: bool,
    /// The n * w product cut at a fixed bit of the mantissa product, not
    /// renormalised first (Series 1's `(top.m * bot.m) >> 14`): `out`
    /// keeps p bits when the mantissa product is >= 1/2, else p - 1.
    prodfix: bool,
    /// How the per-pixel a*x + b*y + c is summed: 0 one operation at a
    /// time, each result cut to `ev` bits; 1 the three terms cut to the
    /// grid of an `ev`-bit mantissa at the largest term's exponent, then
    /// added exactly (an aligning adder); 2 as 1 with the grid one bit
    /// coarser when the sum carries out; 3 added exactly, the sum cut once.
    /// Incremental within the pixel's 32-px tile, from a start value summed
    /// as mode 0: 4 along x from the tile's first column (same row), the
    /// step a floored to the grid of an `inc`-bit mantissa at the start
    /// value's exponent; 5 as 4 with a floored to `inc` significant bits
    /// of its own; 6 and 7 as 4 and 5 but from the tile's first pixel,
    /// stepping b down the rows too.
    evmode: u8,
    inc: u8,
    /// Whose exponent sets the step grid of evmode 4 and 6: 0 the start
    /// value; 1 the larger of the start value and 32 steps of a; 2 that
    /// and 32 steps of b; 3 the constant c; 4 the largest coefficient;
    /// 5 the larger of the start value and the value 32 pixels on; 6 the
    /// row constant b*y + c.
    incref: u8,
    /// The step's rounding to its grid: 0 toward -inf; 1 magnitude
    /// truncated and negatives (-0 included) one lsb lower, as a
    /// sign-magnitude value turned to fixed point by inverting its bits.
    incones: bool,
    /// A -0 coefficient steps as the smallest negative value would: one
    /// grid lsb down per pixel.
    incnz: bool,
    /// Where an incremental row starts: false the tile's first column;
    /// true the polygon's first pixel in that tile row (a span, as the
    /// Series 1 simulator restarts its iteration).
    incspan: bool,
    /// The incremental start value: 0 summed as evmode 0 at `ev`; P the
    /// two products floored to the grid of a P-bit mantissa at c's
    /// exponent and added exactly (fixed point aligned to c, as the steps).
    startfix: u8,
    /// Gradient numerators: 0 three products, sum (y_j - y_k) * p_i; 1..3
    /// two products of differences from vertex r = form - 1 (the Series 1
    /// driver's form), (p_p - p_r)(y_q - y_r) - (p_q - p_r)(y_p - y_r).
    gform: u8,
    /// The area: 0 e1 + e2 + e3; 1..3 two products of coordinate
    /// differences from vertex r = form - 1.
    dform: u8,
    /// The constant: 0 sum e_i * p_i / D; 1..3 p_r - a*x_r - b*y_r from the
    /// divided a, b at vertex r = form - 1; 4..6 the same from the cut a, b.
    cform: u8,
    /// The reciprocal of an exact power of two: 0 exact; k the largest
    /// k-bit mantissa below it, 1/z * (1 - 2^-k) (a (1/2, 1) reciprocal
    /// table cannot hold 1.0).
    rsat: u8,
    /// The reciprocal is accucast-pvr's measured table (`tsp::tsp_recip`), which
    /// replaces `w` and `rsat`; `zpre` must leave a 16-bit mantissa.
    rtab: bool,
    /// The 1/w plane's constant sums (e1*p1 + e3*p3) + e2*p2, as the ISP plane.
    zcord: bool,
    /// The u/w and v/w planes' constant order: 0 as `order`, 1 (q+s)+p, 2 (p+s)+q.
    ucord: u8,
    /// The u/w and v/w planes' gradient sums: 0 as `order`, 1 (q+s)+p, 2 (p+s)+q.
    ugord: u8,
}

const Z24: R = R { m: Mode::Z, p: 24 };
const EXACT: R = R { m: Mode::X, p: 24 };

const COMMITTED: Model = Model {
    vtx: R { m: Mode::D, p: 24 },
    eprod: Z24,
    esub: Z24,
    dsub: Z24,
    gprod: Z24,
    gsum: Z24,
    cprod: Z24,
    csum: Z24,
    rec: Z24,
    rbias: 0,
    mul: Z24,
    cut_ab: R { m: Mode::Z, p: 16 },
    cut_c: R { m: Mode::Z, p: 16 },
    zcut: R { m: Mode::Z, p: 16 },
    ev: R { m: Mode::D, p: 24 },
    w: R { m: Mode::Z, p: 16 },
    out: R { m: Mode::D, p: 17 },
    negz: false,
    order: 0,
    anchor: 0,
    fix: EXACT,
    fix_texel: true,
    zpre: R { m: Mode::Z, p: 16 },
    upre: R { m: Mode::D, p: 16 },
    share: 0,
    cshift: 0,
    nodiv: false,
    prodfix: true,
    evmode: 4,
    inc: 22,
    incref: 3,
    incones: false,
    incnz: true,
    incspan: true,
    startfix: 22,
    gform: 0,
    dform: 0,
    cform: 0,
    rsat: 16,
    rtab: true,
    zcord: true,
    ucord: 0,
    ugord: 0,
};

const NSLOTS: usize = 39;
const CSHIFT: [u8; 5] = [0, 9, 10, 11, 12];
const INCS: [u8; 16] = [6, 7, 8, 9, 10, 12, 14, 16, 18, 19, 20, 21, 22, 23, 24, 26];
const FIXP: [u8; 9] = [8, 10, 12, 14, 16, 18, 20, 22, 24];

impl Model {
    fn r_slot(&mut self, i: usize) -> Option<&mut R> {
        Some(match i {
            0 => &mut self.vtx,
            1 => &mut self.eprod,
            2 => &mut self.esub,
            3 => &mut self.gprod,
            4 => &mut self.gsum,
            5 => &mut self.cprod,
            6 => &mut self.csum,
            7 => &mut self.rec,
            8 => &mut self.mul,
            9 => &mut self.cut_ab,
            10 => &mut self.cut_c,
            11 => &mut self.zcut,
            12 => &mut self.ev,
            13 => &mut self.w,
            14 => &mut self.out,
            15 => &mut self.dsub,
            _ => return None,
        })
    }

    /// Every alternative for slot `i`.
    fn options(&self, i: usize) -> Vec<Model> {
        let mut out = Vec::new();
        match i {
            0..=15 => {
                for m in MODES {
                    for p in PRECS {
                        let mut c = *self;
                        *c.r_slot(i).unwrap() = R { m, p };
                        out.push(c);
                    }
                }
            }
            16 => {
                for b in 0..4 {
                    out.push(Model { rbias: b, ..*self });
                }
            }
            17 => {
                out.push(Model { negz: false, ..*self });
                out.push(Model { negz: true, ..*self });
            }
            18 => {
                for o in 0..3 {
                    out.push(Model { order: o, ..*self });
                }
            }
            19 => {
                for a in 0..4 {
                    out.push(Model { anchor: a, ..*self });
                }
            }
            20 => {
                out.push(Model { fix: EXACT, ..*self });
                for m in [Mode::Z, Mode::D, Mode::U, Mode::N] {
                    for p in FIXP {
                        for ft in [false, true] {
                            out.push(Model { fix: R { m, p }, fix_texel: ft, ..*self });
                        }
                    }
                }
            }
            21 | 22 => {
                for m in MODES {
                    for p in [13u8, 14, 15, 16, 17, 18, 20, 22, 24] {
                        let r = R { m, p };
                        out.push(if i == 21 { Model { zpre: r, ..*self } } else { Model { upre: r, ..*self } });
                    }
                }
            }
            23 => {
                for sh in 0..3 {
                    out.push(Model { share: sh, ..*self });
                }
            }
            24 => {
                for c in CSHIFT {
                    out.push(Model { cshift: c, ..*self });
                }
            }
            25 => {
                out.push(Model { nodiv: false, ..*self });
                out.push(Model { nodiv: true, ..*self });
            }
            26 => {
                out.push(Model { prodfix: false, ..*self });
                out.push(Model { prodfix: true, ..*self });
            }
            27 => {
                for e in 0..8 {
                    out.push(Model { evmode: e, ..*self });
                }
            }
            28 => {
                for g in 0..4 {
                    out.push(Model { gform: g, ..*self });
                }
            }
            29 => {
                for g in 0..4 {
                    out.push(Model { dform: g, ..*self });
                }
            }
            30 => {
                for g in 0..7 {
                    out.push(Model { cform: g, ..*self });
                }
            }
            31 => {
                for k in [0u8, 14, 15, 16, 17, 18] {
                    out.push(Model { rsat: k, ..*self });
                }
            }
            32 => {
                out.push(Model { rtab: false, ..*self });
                if self.zpre.m != Mode::X && self.zpre.p == 16 {
                    out.push(Model { rtab: true, ..*self });
                }
            }
            33 => {
                for inc in INCS {
                    out.push(Model { inc, ..*self });
                }
            }
            34 => {
                for incref in 0..7 {
                    out.push(Model { incref, ..*self });
                }
            }
            35 => {
                out.push(Model { incones: false, ..*self });
                out.push(Model { incones: true, ..*self });
            }
            36 => {
                out.push(Model { incnz: false, ..*self });
                out.push(Model { incnz: true, ..*self });
            }
            37 => {
                out.push(Model { incspan: false, ..*self });
                out.push(Model { incspan: true, ..*self });
            }
            _ => {
                for sf in [0u8, 19, 20, 21, 22, 23, 24, 25, 26, 28] {
                    out.push(Model { startfix: sf, ..*self });
                }
            }
        }
        out
    }

    fn describe(&self) -> String {
        let r = |r: R| match r.m {
            Mode::X => "X".to_string(),
            m => format!("{m:?}{}", r.p),
        };
        format!(
            "vtx={} eprod={} esub={} dsub={} gprod={} gsum={} cprod={} csum={} rec={} rbias={} mul={} cut_ab={} cut_c={} zcut={} ev={} w={} out={} negz={} order={} anchor={} fix={}{} zpre={} upre={} share={} cshift={} nodiv={} prodfix={} evmode={} gform={} dform={} cform={} rsat={} rtab={} inc={} incref={} incones={} incnz={} incspan={} startfix={}",
            r(self.vtx),
            r(self.eprod),
            r(self.esub),
            r(self.dsub),
            r(self.gprod),
            r(self.gsum),
            r(self.cprod),
            r(self.csum),
            r(self.rec),
            self.rbias,
            r(self.mul),
            r(self.cut_ab),
            r(self.cut_c),
            r(self.zcut),
            r(self.ev),
            r(self.w),
            r(self.out),
            self.negz as u8,
            self.order,
            self.anchor,
            r(self.fix),
            if self.fix.m == Mode::X { "" } else if self.fix_texel { "t" } else { "u" },
            r(self.zpre),
            r(self.upre),
            self.share,
            self.cshift,
            self.nodiv as u8,
            self.prodfix as u8,
            self.evmode,
            self.gform,
            self.dform,
            self.cform,
            self.rsat,
            self.rtab as u8,
            self.inc,
            self.incref,
            self.incones as u8,
            self.incnz as u8,
            self.incspan as u8,
            self.startfix
        )
    }

    fn parse(s: &str) -> Model {
        let mut m = COMMITTED;
        for kv in s.split_whitespace() {
            let (k, v) = kv.split_once('=').expect("key=value");
            let rv = || -> R {
                if v == "X" {
                    return EXACT;
                }
                let mode = match &v[..1] {
                    "Z" => Mode::Z,
                    "D" => Mode::D,
                    "U" => Mode::U,
                    "N" => Mode::N,
                    "O" => Mode::O,
                    _ => panic!("mode {v}"),
                };
                R { m: mode, p: v[1..].parse().unwrap() }
            };
            match k {
                "vtx" => m.vtx = rv(),
                "eprod" => m.eprod = rv(),
                "esub" => m.esub = rv(),
                "dsub" => m.dsub = rv(),
                "gprod" => m.gprod = rv(),
                "gsum" => m.gsum = rv(),
                "cprod" => m.cprod = rv(),
                "csum" => m.csum = rv(),
                "rec" => m.rec = rv(),
                "rbias" => m.rbias = v.parse().unwrap(),
                "mul" => m.mul = rv(),
                "cut_ab" => m.cut_ab = rv(),
                "cut_c" => m.cut_c = rv(),
                "zcut" => m.zcut = rv(),
                "ev" => m.ev = rv(),
                "w" => m.w = rv(),
                "out" => m.out = rv(),
                "negz" => m.negz = v == "1",
                "order" => m.order = v.parse().unwrap(),
                "anchor" => m.anchor = v.parse().unwrap(),
                "fix" => {
                    let (body, t) = match v.strip_suffix('t') {
                        Some(b) => (b, true),
                        None => (v.strip_suffix('u').unwrap_or(v), false),
                    };
                    m.fix = if body == "X" {
                        EXACT
                    } else {
                        let mode = match &body[..1] {
                            "Z" => Mode::Z,
                            "D" => Mode::D,
                            "U" => Mode::U,
                            "N" => Mode::N,
                            _ => panic!("fix mode {v}"),
                        };
                        R { m: mode, p: body[1..].parse().unwrap() }
                    };
                    m.fix_texel = t;
                }
                "zpre" => m.zpre = rv(),
                "upre" => m.upre = rv(),
                "share" => m.share = v.parse().unwrap(),
                "cshift" => m.cshift = v.parse().unwrap(),
                "nodiv" => m.nodiv = v == "1",
                "prodfix" => m.prodfix = v == "1",
                "evmode" => m.evmode = v.parse().unwrap(),
                "gform" => m.gform = v.parse().unwrap(),
                "dform" => m.dform = v.parse().unwrap(),
                "cform" => m.cform = v.parse().unwrap(),
                "rsat" => m.rsat = v.parse().unwrap(),
                "rtab" => m.rtab = v == "1",
                "zcord" => m.zcord = v == "1",
                "ucord" => m.ucord = v.parse().unwrap(),
                "ugord" => m.ugord = v.parse().unwrap(),
                "inc" => m.inc = v.parse().unwrap(),
                "incref" => m.incref = v.parse().unwrap(),
                "incones" => m.incones = v == "1",
                "incnz" => m.incnz = v == "1",
                "incspan" => m.incspan = v == "1",
                "startfix" => m.startfix = v.parse().unwrap(),
                _ => panic!("unknown slot {k}"),
            }
        }
        m
    }

    fn sum3(&self, p: f64, q: f64, s: f64, r: R) -> f64 {
        match self.order {
            0 => round(round(p + q, r) + s, r),
            1 => round(round(q + s, r) + p, r),
            _ => round(round(p + s, r) + q, r),
        }
    }

    /// Plane through the triangle for vertex attribute `k` (None = 1/w),
    /// with vertex coordinates taken relative to `o` and the result
    /// evaluated relative to `o + t` (t = (0, 0) except for anchor 2).
    fn plane(&self, v: &[[f64; 5]; 3], k: Option<usize>, o: (f64, f64), t: (f64, f64)) -> [f64; 3] {
        let val = |i: usize| match k {
            Some(k) => round(v[i][2] * v[i][k], self.vtx),
            None => v[i][2],
        };
        let (x1, y1, a1) = (v[0][0] - o.0, v[0][1] - o.1, val(0));
        let (x2, y2, a2) = (v[1][0] - o.0, v[1][1] - o.1, val(1));
        let (x3, y3, a3) = (v[2][0] - o.0, v[2][1] - o.1, val(2));
        let ep = |a: f64, b: f64| round(a * b, self.eprod);
        let e1 = round(ep(x2, y3) - ep(x3, y2), self.esub);
        let e2 = round(ep(x3, y1) - ep(x1, y3), self.esub);
        let e3 = round(ep(x1, y2) - ep(x2, y1), self.esub);
        let gp = |d: f64, a: f64| round(round(d, self.dsub) * a, self.gprod);
        let (xs, ys, at) = ([x1, x2, x3], [y1, y2, y3], [a1, a2, a3]);
        // Differences from vertex r, with p and q the next two in order.
        let rel = |f: u8| {
            let r = f as usize - 1;
            let (p, q) = ((r + 1) % 3, (r + 2) % 3);
            let ds = |w: &[f64; 3], i: usize| round(w[i] - w[r], self.dsub);
            (r, ds(&xs, p), ds(&xs, q), ds(&ys, p), ds(&ys, q), p, q)
        };
        let gs = |p: f64, q: f64, s: f64| {
            if k.is_some() && self.ugord == 1 {
                round(round(q + s, self.gsum) + p, self.gsum)
            } else if k.is_some() && self.ugord == 2 {
                round(round(p + s, self.gsum) + q, self.gsum)
            } else {
                self.sum3(p, q, s, self.gsum)
            }
        };
        let (aa, bb) = if self.gform == 0 {
            (
                gs(gp(y2 - y3, a1), gp(y3 - y1, a2), gp(y1 - y2, a3)),
                gs(gp(x3 - x2, a1), gp(x1 - x3, a2), gp(x2 - x1, a3)),
            )
        } else {
            let (r, xp, xq, yp, yq, p, q) = rel(self.gform);
            let (fp, fq) = (round(at[p] - at[r], self.gsum), round(at[q] - at[r], self.gsum));
            let pr = |a: f64, b: f64| round(a * b, self.gprod);
            (round(pr(fp, yq) - pr(fq, yp), self.gsum), round(pr(fq, xp) - pr(fp, xq), self.gsum))
        };
        let cp = |e: f64, a: f64| round(e * a, self.cprod);
        let cc = if k.is_none() && self.zcord {
            round(round(cp(e1, a1) + cp(e3, a3), self.csum) + cp(e2, a2), self.csum)
        } else if k.is_some() && self.ucord != 0 {
            let (p, q, s) = (cp(e1, a1), cp(e2, a2), cp(e3, a3));
            if self.ucord == 1 { round(round(q + s, self.csum) + p, self.csum) } else { round(round(p + s, self.csum) + q, self.csum) }
        } else {
            self.sum3(cp(e1, a1), cp(e2, a2), cp(e3, a3), self.csum)
        };
        let d = if self.dform == 0 {
            self.sum3(e1, e2, e3, self.csum)
        } else {
            let (_, xp, xq, yp, yq, _, _) = rel(self.dform);
            round(ep(xp, yq) - ep(xq, yp), self.esub)
        };
        let q = 1.0 / d;
        let mut inv = round(q, self.rec);
        let exact = round(q, R { m: Mode::Z, p: 24 }) == q;
        if exact {
            match self.rbias {
                1 if q > 0.0 => inv = step_down(q, self.rec.p.min(24)),
                2 => inv = step_down(q.abs(), self.rec.p.min(24)) * q.signum(),
                3 if q < 0.0 => inv = step_down(q, self.rec.p.min(24)),
                _ => {}
            }
        }
        let (mut a, mut b, mut c) = if self.nodiv {
            (aa, bb, cc)
        } else {
            (round(aa * inv, self.mul), round(bb * inv, self.mul), round(cc * inv, self.mul))
        };
        if self.cform != 0 {
            let r = (self.cform as usize - 1) % 3;
            if self.cform > 3 {
                let cab = if k.is_some() { self.cut_ab } else { self.zcut };
                (a, b) = (round(a, cab), round(b, cab));
            }
            c = round(at[r] - round(cp(a, xs[r]) + cp(b, ys[r]), self.csum), self.csum);
        }
        if t != (0.0, 0.0) {
            c = round(round(c + round(a * t.0, Z24), Z24) + round(b * t.1, Z24), Z24);
        }
        [a, b, c]
    }

    /// The final cut of the coefficients: each on its own, or on the grid
    /// set by the largest of a group (block floating point).
    fn cut(&self, p: &mut [[f64; 3]; 3]) {
        if self.share == 0 {
            for (i, pl) in p.iter_mut().enumerate() {
                let (cab, cc) = if i == 0 { (self.zcut, self.zcut) } else { (self.cut_ab, self.cut_c) };
                *pl = [round(pl[0], cab), round(pl[1], cab), round(pl[2], cc)];
            }
            return;
        }
        let cs = 2f64.powi(self.cshift as i32);
        let groups: &[&[usize]] = if self.share == 1 { &[&[0], &[1], &[2]] } else { &[&[0], &[1, 2]] };
        for g in groups {
            let r = if g[0] == 0 { self.zcut } else { self.cut_ab };
            let big = g.iter().flat_map(|&i| [p[i][0].abs(), p[i][1].abs(), p[i][2].abs() / cs]).fold(0.0, f64::max);
            if big == 0.0 {
                continue;
            }
            // Grid step of a p-bit mantissa at the largest value's exponent.
            let step = 2f64.powi(exponent(big) + 1 - r.p as i32);
            let q = |x: f64, st: f64| fixed(x / st, R { m: r.m, p: 0 }) * st;
            for &i in *g {
                p[i] = [q(p[i][0], step), q(p[i][1], step), q(p[i][2], step * cs)];
            }
        }
    }

    /// The three planes (1/w, u, v) for the pixel at (x, y), and the point
    /// they are evaluated relative to.
    fn planes(&self, v: &[[f64; 5]; 3], x: f64, y: f64) -> ([[f64; 3]; 3], (f64, f64)) {
        let tile = ((x / 32.0).floor() * 32.0, (y / 32.0).floor() * 32.0);
        let (o, t) = match self.anchor {
            1 => (tile, (0.0, 0.0)),
            2 => ((0.0, 0.0), tile),
            3 => ((v[0][0], v[0][1]), (0.0, 0.0)),
            _ => ((0.0, 0.0), (0.0, 0.0)),
        };
        let mut p = [self.plane(v, None, o, t), self.plane(v, Some(3), o, t), self.plane(v, Some(4), o, t)];
        self.cut(&mut p);
        (p, (o.0 + t.0, o.1 + t.1))
    }

    /// negz: a -0 product term counts as negative, so a positive sum it
    /// joins comes out one lsb (at ev precision) low.
    /// `x0`: the x of the polygon's first sample in this tile row.
    fn eval(&self, p: &[f64; 3], x: f64, y: f64, x0: f64) -> f64 {
        if self.evmode < 4 {
            return self.eval_direct(p, x, y);
        }
        let direct = Model { evmode: 0, ..*self };
        let tx = if self.incspan { x0 - 0.5 } else { (x / 32.0).floor() * 32.0 };
        let (ty, my) = if self.evmode >= 6 { ((y / 32.0).floor() * 32.0, y - 0.5 - (y / 32.0).floor() * 32.0) } else { (y - 0.5, 0.0) };
        // startfix: fixed point on the grid of a `startfix`-bit mantissa at
        // the exponent of c (incref 3) or of the row constant b*y + c
        // (incref 6): the a*x0 product floored to it (a -0 product counts
        // as one lsb down under incnz), b*y + c added exactly.
        let rowc = p[1] * (ty + 0.5) + p[2];
        let fixref = if self.incref == 6 { rowc } else { p[2] };
        let start = if self.startfix != 0 && fixref != 0.0 {
            let g = 2f64.powi(exponent(fixref) + 1 - self.startfix as i32);
            let nz = |v: f64| self.incnz && v == 0.0 && v.is_sign_negative();
            let q = |v: f64| if nz(v) { -g } else { (v / g).floor() * g };
            // A -0 b pulls the row constant down by less than any step.
            q(p[0] * (tx + 0.5)) + rowc - if nz(p[1]) { g / 256.0 } else { 0.0 }
        } else {
            direct.eval_direct(p, tx + 0.5, ty + 0.5)
        };
        if start == 0.0 {
            return direct.eval_direct(p, x, y);
        }
        let step = |c: f64| {
            if self.evmode % 2 == 1 {
                round(c, R { m: Mode::D, p: self.inc })
            } else {
                let ex = |v: f64| if v == 0.0 { i32::MIN } else { exponent(v) };
                let e = match self.incref {
                    0 => ex(start),
                    1 => ex(start).max(ex(p[0] * 32.0)),
                    2 => ex(start).max(ex(p[0] * 32.0)).max(ex(p[1] * 32.0)),
                    3 => ex(p[2]),
                    6 => ex(rowc),
                    4 => ex(p[0]).max(ex(p[1])).max(ex(p[2])),
                    _ => ex(start).max(ex(start + 32.0 * p[0])),
                };
                if e == i32::MIN {
                    return c;
                }
                let g = 2f64.powi(e + 1 - self.inc as i32);
                if self.incnz && c == 0.0 && c.is_sign_negative() {
                    -g
                } else if !self.incones {
                    (c / g).floor() * g
                } else if c.is_sign_negative() {
                    -(c.abs() / g).floor() * g - g
                } else {
                    (c / g).floor() * g
                }
            }
        };
        start + (x - 0.5 - tx) * step(p[0]) + my * step(p[1])
    }

    fn eval_direct(&self, p: &[f64; 3], x: f64, y: f64) -> f64 {
        let r = self.ev;
        let nz = |t: f64| t == 0.0 && t.is_sign_negative();
        if self.evmode != 0 && r.m != Mode::X {
            let (tx, ty, c) = (p[0] * x, p[1] * y, p[2]);
            let big = tx.abs().max(ty.abs()).max(c.abs());
            if big == 0.0 {
                return 0.0;
            }
            let step = 2f64.powi(exponent(big) + 1 - r.p as i32);
            let q = |v: f64, st: f64| {
                let m = v / st;
                (match r.m {
                    Mode::O => if m < 0.0 { m.trunc() - 1.0 } else { m.trunc() },
                    md => fixed(m, R { m: md, p: 0 }),
                }) * st
            };
            let mut s = match self.evmode {
                1 => q(tx, step) + q(ty, step) + q(c, step),
                2 => {
                    let s = q(tx, step) + q(ty, step) + q(c, step);
                    if s != 0.0 && exponent(s) > exponent(big) { q(tx, step * 2.0) + q(ty, step * 2.0) + q(c, step * 2.0) } else { s }
                }
                _ => round(tx + ty + c, r),
            };
            if self.negz && (nz(tx) || nz(ty)) && s > 0.0 {
                s -= step;
            }
            return s;
        }
        let (tx, ty) = (round(p[0] * x, r), round(p[1] * y, r));
        let s = round(round(tx + ty, r) + p[2], r);
        if self.negz && (nz(tx) || nz(ty)) && s > 0.0 {
            return s - 2f64.powi(exponent(s) - (r.p.min(52) as i32 - 1));
        }
        s
    }

    /// Mismatched u and v coordinates of one triangle for the given planes
    /// (1/w, u/w, v/w; anchor 0).
    fn tri_misses(&self, t: &Tri, pl: &[[f64; 3]; 3]) -> (usize, usize) {
        let [pz, pu, pv] = *pl;
        let (mut bu, mut bv) = (0, 0);
        let mut span = (f64::NAN, f64::NAN, 0.0);
        for s in &t.s {
            let tile = (s.x / 32.0).floor();
            if span.0 != s.y || span.1 != tile {
                span = (s.y, tile, s.x);
            }
            let x0 = span.2;
            let z = round(self.eval(&pz, s.x, s.y, x0), self.zpre);
            let w = accucast_pvr::tsp::tsp_recip(z);
            let coord = |p: &[f64; 3], sc: f64| {
                let n = round(self.eval(p, s.x, s.y, x0), self.upre);
                let lost = n != 0.0 && exponent(n * w) == exponent(n) + exponent(w);
                let u = round(n * w, R { m: self.out.m, p: self.out.p - lost as u8 });
                ((u * sc - t.off).floor() as i64).rem_euclid(sc as i64) as u16
            };
            bu += usize::from(coord(&pu, t.su) != s.hu);
            bv += usize::from(coord(&pv, t.sv) != s.hv);
        }
        (bu, bv)
    }

    /// Mismatched coordinates per fixture.
    fn score(&self, fx: &[Fixture]) -> Vec<usize> {
        fx.iter()
            .map(|f| {
                let mut bad = 0;
                let debug = *DEBUG;
                for (ti, t) in f.tris.iter().enumerate() {
                    // Planes per tile when the anchor depends on the pixel.
                    let mut cache: Vec<((i64, i64), [[f64; 3]; 3], (f64, f64))> = Vec::new();
                    // Samples come row by row, left to right: the first of a
                    // (row, tile) is where the polygon's span starts.
                    let mut span = (f64::NAN, f64::NAN, 0.0);
                    for s in &t.s {
                        let tile = (s.x / 32.0).floor();
                        if span.0 != s.y || span.1 != tile {
                            span = (s.y, tile, s.x);
                        }
                        let x0 = span.2;
                        let key = if matches!(self.anchor, 1 | 2) {
                            ((s.x / 32.0).floor() as i64, (s.y / 32.0).floor() as i64)
                        } else {
                            (0, 0)
                        };
                        let (pl, org) = match cache.iter().find(|c| c.0 == key) {
                            Some(c) => (c.1, c.2),
                            None => {
                                let (pl, org) = self.planes(&t.v, s.x, s.y);
                                cache.push((key, pl, org));
                                (pl, org)
                            }
                        };
                        let [pz, pu, pv] = pl;
                        let (sx, sy) = (s.x - org.0, s.y - org.1);
                        let z = round(self.eval(&pz, sx, sy, x0 - org.0), self.zpre);
                        let pow2 = z != 0.0 && z.abs() == 2f64.powi(exponent(z));
                        let w = if self.rtab && self.zpre.m != Mode::X && self.zpre.p == 16 {
                            Some(accucast_pvr::tsp::tsp_recip(z))
                        } else if self.w.m == Mode::X {
                            None
                        } else if self.rsat != 0 && pow2 {
                            Some(1.0 / z * (1.0 - 2f64.powi(-(self.rsat as i32))))
                        } else {
                            Some(round(1.0 / z, self.w))
                        };
                        let coord = |p: &[f64; 3], sc: f64| {
                            let n = round(self.eval(p, sx, sy, x0 - org.0), self.upre);
                            let u = match w {
                                Some(w) if self.prodfix && n != 0.0 && self.out.m != Mode::X => {
                                    // Mantissas in [1, 2): the product is in [1, 4).
                                    let lost = exponent(n * w) == exponent(n) + exponent(w);
                                    round(n * w, R { m: self.out.m, p: self.out.p - lost as u8 })
                                }
                                Some(w) => round(n * w, self.out),
                                None => round(n / z, self.out),
                            };
                            let u = if self.fix.m == Mode::X {
                                u * sc
                            } else if self.fix_texel {
                                fixed(u * sc / t.sub, self.fix) * t.sub
                            } else {
                                fixed(u, self.fix) * sc
                            };
                            let mut tie = None;
                            if *TIE && (u - t.off) == (u - t.off).floor() {
                                if let Some(w) = w {
                                    let mant = |v: f64| (v.abs() / 2f64.powi(exponent(v) - 15)) as u32;
                                    // How far the exact n*w lies above the boundary, in 2^-16 of the value.
                                    tie = Some(((n * w * sc - u) / (u).abs() * 65536.0, mant(n), mant(w)));
                                }
                            }
                            (((u - t.off).floor() as i64).rem_euclid(sc as i64) as u16, u - t.off, tie)
                        };
                        let ((cu, mu, tu), (cv, mv, tv)) = (coord(&pu, t.su), coord(&pv, t.sv));
                        for (c, h, tie) in [(cu, s.hu, tu), (cv, s.hv, tv)] {
                            if let Some((gap, mn, mw)) = tie {
                                // name, polygon, model == hardware, gap, mantissas of n and w.
                                eprintln!("TIE {} {} {} {:.4} {} {}", f.name, ti, (c == h) as u8, gap, mn, mw);
                            }
                        }
                        if debug && (cu != s.hu || cv != s.hv) {
                            // name, polygon, x, y, then per axis: model index,
                            // hardware index, model value, exact value; z, sub.
                            eprintln!(
                                "MISS {} {} {} {} {} {} {:.6} {:.6} {} {} {:.6} {:.6} {:e} {}",
                                f.name, ti, s.x, s.y, cu, s.hu, mu, s.ue, cv, s.hv, mv, s.ve, z, t.sub
                            );
                        }
                        bad += usize::from(cu != s.hu) + usize::from(cv != s.hv);
                    }
                }
                bad
            })
            .collect()
    }
}

static DEBUG: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("UVDEBUG").is_ok());
/// UVTIE=1: list every coordinate the model puts exactly on a texel
/// boundary (single-threaded `eval` only: the lines interleave otherwise).
static TIE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("UVTIE").is_ok());

// ---------------------------------------------------------------- search

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The search's starting point: the committed model, or UVSTART ('<k=v ...>'
/// over the committed model) when set.
fn start_model() -> Model {
    std::env::var("UVSTART").map_or(COMMITTED, |s| Model::parse(&s))
}

fn random_model(rng: &mut Rng) -> Model {
    let mut m = start_model();
    for i in 0..NSLOTS {
        // Perturb about a third of the slots so starts stay plausible.
        if rng.below(3) == 0 {
            let opts = m.options(i);
            m = opts[rng.below(opts.len())];
        }
    }
    m
}

/// The search objective: each fixture's miss rate in parts per million,
/// summed, so the fixtures count equally whatever their size (UVRAW=1: the
/// plain total of mismatched coordinates).
fn objective(m: &Model, fx: &[Fixture]) -> usize {
    objective_of(&m.score(fx), fx)
}

/// [`objective`] from a model's per-fixture scores.
fn objective_of(s: &[usize], fx: &[Fixture]) -> usize {
    if std::env::var("UVRAW").is_ok() {
        return s.iter().sum();
    }
    s.iter().zip(fx).map(|(&b, f)| b * 1_000_000 / (2 * f.tris.iter().map(|t| t.s.len()).sum::<usize>()).max(1)).sum()
}

fn descend(start: Model, fx: &[Fixture], rng: &mut Rng) -> (usize, Model) {
    let mut best = start;
    let mut best_s: usize = objective(&best, fx);
    loop {
        let mut improved = false;
        let mut order: Vec<usize> = (0..NSLOTS).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i + 1));
        }
        for i in order {
            for c in best.options(i) {
                if c == best {
                    continue;
                }
                let s = objective(&c, fx);
                if s < best_s {
                    best_s = s;
                    best = c;
                    improved = true;
                }
            }
        }
        if !improved {
            return (best_s, best);
        }
    }
}

/// Coordinate descent that never makes any fixture worse: each round scores
/// every single-slot change (in parallel), prints those that improve at
/// least one fixture and regress none, and takes the one with the lowest
/// objective. Stops when no such change is left.
fn pareto(start: Model, fx: &[Fixture], names: &[String]) {
    let mut best = start;
    let mut bs = best.score(fx);
    println!("start {:?} total {}\n  {}", bs, bs.iter().sum::<usize>(), best.describe());
    loop {
        let cands: Vec<Model> = (0..NSLOTS).flat_map(|i| best.options(i)).filter(|c| *c != best).collect();
        let next = AtomicUsize::new(0);
        let found: Mutex<Vec<(usize, Vec<usize>, Model)>> = Mutex::new(Vec::new());
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(c) = cands.get(i) else { break };
                    let s = c.score(fx);
                    if s.iter().zip(&bs).all(|(a, b)| a <= b) && s != bs {
                        let o = objective_of(&s, fx);
                        found.lock().unwrap().push((o, s, *c));
                    }
                });
            }
        });
        let mut f = found.into_inner().unwrap();
        if f.is_empty() {
            println!("no further change improves without a regression");
            return;
        }
        f.sort_by_key(|x| x.0);
        for (o, s, c) in &f {
            let d: Vec<_> = names.iter().zip(s.iter().zip(&bs)).filter(|(_, (a, b))| a != b).map(|(n, (a, b))| format!("{n} {b}->{a}")).collect();
            println!("  candidate objective {o}: {}  [{}]", d.join(" "), diff(&best, c));
        }
        best = f[0].2;
        bs = f[0].1.clone();
        println!("take: total {} objective {}\n  {}", bs.iter().sum::<usize>(), f[0].0, best.describe());
    }
}

/// Every combination of the per-pixel slots (zpre, w, upre, out, prodfix)
/// over the start model's setup: the per-pixel stage searched exhaustively
/// rather than one slot at a time. Prints the best by objective and every
/// combination that regresses no fixture.
fn grid(start: Model, fx: &[Fixture], names: &[String]) {
    let bs = start.score(fx);
    println!("start {:?} total {} objective {}", bs, bs.iter().sum::<usize>(), objective(&start, fx));
    let rs = |modes: &[Mode], ps: &[u8], exact: bool| -> Vec<R> {
        let mut v: Vec<R> = modes.iter().flat_map(|&m| ps.iter().map(move |&p| R { m, p })).collect();
        if exact {
            v.push(EXACT);
        }
        v
    };
    let mut cands = Vec::new();
    for zpre in rs(&[Mode::Z], &[14, 15, 16, 17, 18, 19, 20, 22], true) {
        for w in rs(&[Mode::Z], &[14, 15, 16, 17, 18, 19, 20], false) {
            for upre in rs(&[Mode::D, Mode::Z, Mode::O], &[14, 15, 16, 17, 18, 19, 20, 22], true) {
                for out in rs(&[Mode::D], &[14, 15, 16, 17, 18, 20], true) {
                    for prodfix in [false, true] {
                        if prodfix && out.m == Mode::X {
                            continue;
                        }
                        cands.push(Model { zpre, w, upre, out, prodfix, ..start });
                    }
                }
            }
        }
    }
    report(start, cands, fx, names);
}

/// Score `cands` on every core; print the best by objective and every one
/// that regresses no fixture against `start`.
fn report(start: Model, cands: Vec<Model>, fx: &[Fixture], names: &[String]) {
    let bs = start.score(fx);
    println!("start {:?} total {}; {} combinations", bs, bs.iter().sum::<usize>(), cands.len());
    let next = AtomicUsize::new(0);
    let found: Mutex<Vec<(usize, Vec<usize>, Model)>> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(c) = cands.get(i) else { break };
                let s = c.score(fx);
                let o = objective_of(&s, fx);
                found.lock().unwrap().push((o, s, *c));
            });
        }
    });
    let mut f = found.into_inner().unwrap();
    f.sort_by_key(|x| x.0);
    let line = |(o, s, c): &(usize, Vec<usize>, Model)| {
        let d: Vec<_> = names.iter().zip(s).map(|(n, a)| format!("{}={a}", &n[3..])).collect();
        format!("  {o} total {} [{}] {}", s.iter().sum::<usize>(), diff(&start, c), d.join(" "))
    };
    println!("best by objective:");
    for x in f.iter().take(25) {
        println!("{}", line(x));
    }
    println!("no fixture worse than the start:");
    for x in f.iter().filter(|x| x.1.iter().zip(&bs).all(|(a, b)| a <= b) && x.1 != bs).take(25) {
        println!("{}", line(x));
    }
}

/// The slots where `b` differs from `a`, as `key=value` from describe().
fn diff(a: &Model, b: &Model) -> String {
    let (da, db) = (a.describe(), b.describe());
    da.split(' ').zip(db.split(' ')).filter(|(x, y)| x != y).map(|(_, y)| y).collect::<Vec<_>>().join(" ")
}

/// For every triangle: the committed planes, then the plane coefficients
/// (1/w, u/w, v/w: c within +-2, a and b within +-1 steps of the 16-bit
/// lattice) that best reproduce the hardware's texel choices. Prints the
/// offsets, so the hardware's plane setup can be read as integers.
fn planefit(m: &Model, fx: &[Fixture]) {
    let jobs: Vec<(usize, usize)> = fx.iter().enumerate().flat_map(|(i, f)| (0..f.tris.len()).map(move |j| (i, j))).collect();
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<(usize, usize, String)>> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                if k >= jobs.len() {
                    break;
                }
                let (fi, ti) = jobs[k];
                let t = &fx[fi].tris[ti];
                let (base, _) = m.planes(&t.v, 0.0, 0.0);
                let (b0u, b0v) = m.tri_misses(t, &base);
                let lat = |v: f64, d: i32| if v == 0.0 { v } else { v + d as f64 * 2f64.powi(exponent(v) - 15) };
                let offs: Vec<(i32, i32, i32)> =
                    (-2..=2).flat_map(|c| (-1..=1).flat_map(move |a| (-1..=1).map(move |b| (c, a, b)))).collect();
                let pert = |p: &[f64; 3], o: (i32, i32, i32)| [lat(p[0], o.1), lat(p[1], o.2), lat(p[2], o.0)];
                // Best u and v offsets for every z offset.
                let mut best: Option<(usize, usize, usize, (i32, i32, i32), (i32, i32, i32), (i32, i32, i32))> = None;
                let zoffs: Vec<(i32, i32, i32)> = if std::env::var("ZFREE").is_ok() { offs.clone() } else { vec![(0, 0, 0)] };
                for &oz in &zoffs {
                    let pz = pert(&base[0], oz);
                    let (mut bu, mut bv) = ((usize::MAX, (0, 0, 0)), (usize::MAX, (0, 0, 0)));
                    for &o in &offs {
                        let (mu, _) = m.tri_misses(t, &[pz, pert(&base[1], o), base[2]]);
                        if mu < bu.0 || (mu == bu.0 && cost(o) < cost(bu.1)) {
                            bu = (mu, o);
                        }
                        let (_, mv) = m.tri_misses(t, &[pz, base[1], pert(&base[2], o)]);
                        if mv < bv.0 || (mv == bv.0 && cost(o) < cost(bv.1)) {
                            bv = (mv, o);
                        }
                    }
                    let tot = bu.0 + bv.0;
                    let better = match &best {
                        None => true,
                        Some(b) => tot < b.0 + b.1 || (tot == b.0 + b.1 && cost(oz) + cost(bu.1) + cost(bv.1) < cost(b.3) + cost(b.4) + cost(b.5)),
                    };
                    if better {
                        best = Some((bu.0, bv.0, 0, oz, bu.1, bv.1));
                    }
                }
                let b = best.unwrap();
                let line = format!(
                    "{} {:3} px={:5} area={:10.3} z={:.4} misses u {:4} v {:4} -> u {:4} v {:4}  dz(c,a,b)={:?} du={:?} dv={:?}",
                    fx[fi].name, ti, t.s.len(),
                    (t.v[1][0] - t.v[0][0]) * (t.v[2][1] - t.v[0][1]) - (t.v[2][0] - t.v[0][0]) * (t.v[1][1] - t.v[0][1]),
                    t.v[0][2], b0u, b0v, b.0, b.1, b.3, b.4, b.5
                );
                out.lock().unwrap().push((fi, ti, line));
            });
        }
    });
    let mut o = out.into_inner().unwrap();
    o.sort();
    for (_, _, l) in o {
        println!("{l}");
    }
}

fn cost(o: (i32, i32, i32)) -> i32 {
    o.0.abs() + o.1.abs() + o.2.abs()
}

// ------------------------------------------------ plane-target fitting

/// The hardware's plane coefficients as read by `planefit`: per polygon and
/// plane (1/w, u/w, v/w) the committed model's coefficients moved by the
/// lattice offsets that reproduce the texel choices (None when the fit left
/// more than a few misses, or for a plane no pixel constrains).
struct Target {
    fi: usize,
    ti: usize,
    planes: [Option<[f64; 3]>; 3],
}

fn lat(v: f64, d: i32) -> f64 {
    if v == 0.0 { v } else { v + d as f64 * 2f64.powi(exponent(v) - 15) }
}

fn load_targets(dir: &str, fx: &[Fixture], m: &Model) -> Vec<Target> {
    let mut out = Vec::new();
    for (fi, f) in fx.iter().enumerate() {
        let path = format!("{dir}/pf_{}.txt", f.name);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines() {
            let nums: Vec<&str> = line.split_whitespace().collect();
            if nums.len() < 10 {
                continue;
            }
            let ti: usize = nums[1].parse().unwrap();
            let get = |key: &str| line.split(key).nth(1).map(|r| r.split(|c: char| c == ' ').next().unwrap().to_string());
            let after = |key: &str| -> Vec<i32> {
                let r = line.split(key).nth(1).unwrap();
                r.trim_start_matches('(').split(')').next().unwrap().split(',').map(|x| x.trim().parse().unwrap()).collect()
            };
            let _ = get;
            let tail = line.split("misses").nth(1).unwrap();
            let n: Vec<usize> = tail.split("->").map(|h| h.split_whitespace().filter_map(|w| w.parse().ok()).collect::<Vec<usize>>()).flat_map(|v| v).collect();
            let (bu, bv, ru, rv) = (n[0], n[1], n[2], n[3]);
            let _ = (bu, bv);
            let dz = after("dz(c,a,b)=");
            let du = after("du=");
            let dv = after("dv=");
            let t = &fx[fi].tris[ti];
            let (base, _) = m.planes(&t.v, 0.0, 0.0);
            let mk = |p: &[f64; 3], d: &[i32]| [lat(p[0], d[1]), lat(p[1], d[2]), lat(p[2], d[0])];
            let tz = ru <= 3 && rv <= 3;
            out.push(Target {
                fi,
                ti,
                planes: [tz.then(|| mk(&base[0], &dz)), (ru <= 3).then(|| mk(&base[1], &du)), (rv <= 3).then(|| mk(&base[2], &dv))],
            });
        }
    }
    out
}

/// Coefficients (of those the targets trust) the model does not reproduce.
fn coef_misses(m: &Model, fx: &[Fixture], tg: &[Target]) -> usize {
    let mut bad = 0;
    for t in tg {
        let (pl, _) = m.planes(&fx[t.fi].tris[t.ti].v, 0.0, 0.0);
        for k in 0..3 {
            if let Some(want) = t.planes[k] {
                for j in 0..3 {
                    bad += usize::from(pl[k][j] != want[j]);
                }
            }
        }
    }
    bad
}

const SETUP_SLOTS: [usize; 19] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 15, 16, 18, 24, 28, 29, 30];

fn fit_targets(dir: &str, fx: &[Fixture]) {
    let base = std::env::var("UVSTART").map_or_else(|_| start_model(), |v| Model::parse(&v));
    let tg = load_targets(dir, fx, &COMMITTED);
    let n: usize = tg.iter().map(|t| t.planes.iter().flatten().count() * 3).sum();
    println!("{} polygons, {} target coefficients; committed misses {}", tg.len(), n, coef_misses(&base, fx, &tg));
    let mut best = base;
    let mut score = coef_misses(&best, fx, &tg);
    loop {
        let mut improved = false;
        for &i in &SETUP_SLOTS {
            let cands: Vec<Model> = best.options(i);
            let scored: Vec<(usize, Model)> = std::thread::scope(|sc| {
                let hs: Vec<_> = cands.chunks(cands.len().div_ceil(24).max(1)).map(|ch| sc.spawn(|| ch.iter().map(|c| (coef_misses(c, fx, &tg), *c)).collect::<Vec<_>>())).collect();
                hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
            });
            if let Some((s, m)) = scored.into_iter().min_by_key(|x| x.0) {
                if s < score {
                    println!("slot {i}: {score} -> {s}  {}", diff(&best, &m));
                    score = s;
                    best = m;
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
    if std::env::var("LISTMISS").is_ok() {
        for t in &tg {
            let (pl, _) = best.planes(&fx[t.fi].tris[t.ti].v, 0.0, 0.0);
            for k in 0..3 {
                if let Some(want) = t.planes[k] {
                    for j in 0..3 {
                        if pl[k][j] != want[j] {
                            let u = 2f64.powi(exponent(want[j]) - 15);
                            println!("MISMATCH {} {} plane {} coef {} delta {}", fx[t.fi].name, t.ti, ["z", "u", "v"][k], ["a", "b", "c"][j], (want[j] - pl[k][j]) / u);
                        }
                    }
                }
            }
        }
    }
    println!("final {score}\n  {}", best.describe());
    // Pairs and triples of related slots, exhaustively.
    let groups: [&[usize]; 7] = [&[5, 6], &[3, 4], &[1, 2], &[7, 8], &[5, 6, 18], &[3, 4, 18], &[0, 5]];
    for g in groups {
        let mut cands = vec![best];
        for &i in g {
            cands = cands.iter().flat_map(|c| c.options(i)).collect();
        }
        let scored: Vec<(usize, Model)> = std::thread::scope(|sc| {
            let hs: Vec<_> = cands.chunks(cands.len().div_ceil(24).max(1)).map(|ch| sc.spawn(|| ch.iter().map(|c| (coef_misses(c, fx, &tg), *c)).collect::<Vec<_>>())).collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        let mut v = scored;
        v.sort_by_key(|x| x.0);
        println!("group {g:?}: {} candidates; best {}:", v.len(), v[0].0);
        for (s, m) in v.iter().take(4) {
            println!("  {s}  {}", diff(&best, m));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = args.get(1).expect("usage: uvsearch <data-dir> [restarts] [seed] | eval '<params>'");
    let fx = load(dir);
    let names: Vec<_> = fx.iter().map(|f| f.name.clone()).collect();
    let show = |m: &Model| {
        let s = m.score(&fx);
        let detail: Vec<_> = names.iter().zip(&s).map(|(n, v)| format!("{n}={v}")).collect();
        format!("total {} ({}) objective {}", s.iter().sum::<usize>(), detail.join(" "), objective(m, &fx))
    };
    if args.get(2).map(String::as_str) == Some("eval") {
        let m = Model::parse(args.get(3).map_or("", String::as_str));
        println!("{}\n  {}", show(&m), m.describe());
        return;
    }
    if args.get(2).map(String::as_str) == Some("fit") {
        fit_targets(dir, &fx);
        return;
    }
    if args.get(2).map(String::as_str) == Some("planefit") {
        planefit(&start_model(), &fx);
        return;
    }
    if args.get(2).map(String::as_str) == Some("setupgrid") {
        let start = start_model();
        let mut cands = Vec::new();
        for gform in 0..4 {
            for dform in 0..4 {
                for cform in 0..7 {
                    for order in 0..3 {
                        cands.push(Model { gform, dform, cform, order, ..start });
                    }
                }
            }
        }
        report(start, cands, &fx, &names);
        return;
    }
    if args.get(2).map(String::as_str) == Some("incgrid") {
        let start = start_model();
        let mut cands = Vec::new();
        for startfix in [0u8, 20, 21, 22, 23, 24, 25, 26, 28] {
            for inc in [21u8, 22, 23] {
                for ev in [R { m: Mode::O, p: 24 }, R { m: Mode::D, p: 24 }, R { m: Mode::D, p: 22 }] {
                    for incnz in [false, true] {
                        for negz in [false, true] {
                            if startfix != 0 && (ev.p != 24 || ev.m != Mode::D) {
                                continue;
                            }
                            cands.push(Model { evmode: 4, incref: 3, incspan: true, inc, ev, incnz, negz, startfix, ..start });
                        }
                    }
                }
            }
        }
        report(start, cands, &fx, &names);
        return;
    }
    if args.get(2).map(String::as_str) == Some("evgrid") {
        let start = start_model();
        let mut cands = Vec::new();
        for evmode in 0..4 {
            for m in [Mode::Z, Mode::D, Mode::O, Mode::N] {
                for p in [16u8, 17, 18, 19, 20, 21, 22, 23, 24, 26, 28] {
                    for negz in [false, true] {
                        cands.push(Model { evmode, ev: R { m, p }, negz, ..start });
                    }
                }
            }
        }
        cands.push(Model { ev: EXACT, ..start });
        report(start, cands, &fx, &names);
        return;
    }
    if args.get(2).map(String::as_str) == Some("grid") {
        grid(start_model(), &fx, &names);
        return;
    }
    if args.get(2).map(String::as_str) == Some("pareto") {
        pareto(start_model(), &fx, &names);
        return;
    }
    let restarts: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(48);
    let seed: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0x5EED);
    let t0 = std::time::Instant::now();
    println!("committed: {}", show(&COMMITTED));
    println!("start:     {}\n  {}", show(&start_model()), start_model().describe());
    let n = 50;
    for _ in 0..n {
        COMMITTED.score(&fx);
    }
    println!("one evaluation: {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);

    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Model)>> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= restarts {
                    break;
                }
                let mut rng = Rng(seed ^ (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                let start = if i == 0 { start_model() } else { random_model(&mut rng) };
                let (s, m) = descend(start, &fx, &mut rng);
                println!("[{:6.1}s] restart {i:3}: objective {s}  {}", t0.elapsed().as_secs_f64(), m.describe());
                results.lock().unwrap().push((s, m));
            });
        }
    });
    let mut r = results.into_inner().unwrap();
    r.sort_by_key(|x| x.0);
    r.dedup_by(|a, b| a.1 == b.1);
    println!("\nbest models:");
    for (_, m) in r.iter().take(8) {
        println!("{}\n  {}", show(m), m.describe());
    }
}
