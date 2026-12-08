//! The TSP's planes in fixed point (`shaders/tsp_fx.glsl`).
//!
//! `crate::tsp::ev_hw` evaluates a plane in f64 as
//!   q(a*x0) + (b*y + c - d) + (x - x0) * q(a),   q(v) = floor(v/g)*g,  g = 2^(expo(c)-21),
//! with d = g/256 when b is -0 (and -g for q of a -0). Every term is a whole multiple of
//! a unit 2^U: U = expo(c) - 29 covers c (16 significant bits), g and g/256, and b*y
//! needs U <= expo(b) - 16 (b has 16 bits, y is a half-integer). If the terms' sum
//! stays below 2^52 units at every sample a tile can have, each f64 operation in it is
//! exact, and the shader's 64-bit integer sum equals the model's result exactly.
//! [`FxPlane::new`] works out U and the integer forms, and refuses a plane outside
//! those bounds (its tile then goes to the CPU).
//!
//! Layout (std430, 56 bytes) mirrored by `FxPlane` in `shaders/tsp_fx.glsl`.

use crate::isp::Plane;
use crate::tsp::expo;

pub const FX_BYTES: usize = 56;

/// Flags.
pub const FX_ZERO: u32 = 1; // a, b and c all zero: the plane evaluates to 0
pub const FX_A_NEGZERO: u32 = 2; // a is -0: q(a*x0) and q(a) are -g
pub const FX_A_NEG: u32 = 4; // a < 0: a*x0 is -0 when x0 is 0
/// c is 0: ev_hw's other form, `floor_bits(floor_bits(a*x0, 24) + floor_bits(b*y, 24),
/// 24) + (x - x0)*a`, all at the unit of a's or b's lowest bit: a*x0 is `ma*X2 << sa`,
/// b*y is `mb*Y2 << sb` and (x - x0)*a is `d*ma << gu`.
pub const FX_C0: u32 = 8;
/// Outside the integer bounds: the polygon's tiles go to the CPU.
pub const FX_SOFT: u32 = 16;

/// The largest doubled coordinate a sample or span start can have (x, y < 2048 + 1/2).
const X2_MAX: f64 = 4161.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FxPlane {
    /// c, q(a) and the -0 b correction, in units 2^U.
    pub c: i64,
    pub qa: i64,
    pub del: i64,
    /// a as a signed 16-bit-ish integer m with a = m * 2^(ea-15), and the shift that
    /// takes m * X2 to units of g (a*x0/g = m*X2*2^sa, floored).
    pub ma: i32,
    pub sa: i32,
    /// log2(g) - U: units of g to units of U.
    pub gu: i32,
    /// b = mb * 2^(eb-15); b*y in units U is mb*Y2 << sb.
    pub mb: i32,
    pub sb: i32,
    pub u: i32,
    pub flags: u32,
}

pub(crate) use crate::tsp::pow2;

/// `v` as m * 2^(e-15) with |m| < 2^16, if it has at most 16 significant bits.
fn m16(v: f64) -> Option<(i32, i32)> {
    if v == 0.0 {
        return Some((0, 0));
    }
    if !v.is_finite() || v.to_bits() & 0x7FF0_0000_0000_0000 == 0 {
        return None;
    }
    let e = expo(v);
    let m = v / pow2(e - 15);
    (m.fract() == 0.0 && m.abs() < 65536.0).then_some((m as i32, e))
}

impl FxPlane {
    pub fn new(p: &Plane) -> Option<Self> {
        Self::check(p).ok()
    }

    /// The plane in fixed point, or why not.
    pub fn check(p: &Plane) -> Result<Self, &'static str> {
        let neg0 = |v: f64| v == 0.0 && v.is_sign_negative();
        if p.a == 0.0 && p.b == 0.0 && p.c == 0.0 {
            return Ok(Self { flags: FX_ZERO, ..Default::default() });
        }
        if p.c == 0.0 {
            return Self::check_c0(p);
        }
        let (ma, ea) = m16(p.a).ok_or("a not 16-bit")?;
        let (mb, eb) = m16(p.b).ok_or("b not 16-bit")?;
        let (mc, ec) = m16(p.c).ok_or("c not 16-bit")?;
        let ge = ec - 21;
        if !(-900..=900).contains(&ec) {
            return Err("c's exponent out of range");
        }
        let mut u = ge - 8;
        if mb != 0 {
            u = u.min(eb - 16);
        }
        let gu = ge - u;
        // q(a) in units of g: floor(a / g), or -1 for a -0.
        let qa_g: f64 = if neg0(p.a) { -1.0 } else { (p.a / pow2(ge)).floor() };
        let scale = pow2(gu);
        let c_u = mc as f64 * pow2(ec - 15 - u);
        let del = if neg0(p.b) { pow2(ge - 8 - u) } else { 0.0 };
        // Bounds over every sample: |q(a*x0)|, |b*y|, |c|, d, 31 |q(a)|.
        let ax0 = (p.a.abs() * X2_MAX / 2.0 / pow2(ge) + 1.0) * scale;
        let by = p.b.abs() * X2_MAX / 2.0 / pow2(u);
        let total = ax0 + by + c_u.abs() + del + 31.0 * (qa_g.abs() + 1.0) * scale;
        if total.is_nan() || total >= pow2(52) {
            return Err(if by > pow2(50) || c_u.abs() > pow2(50) { "b far below c (unit too fine)" } else { "a far above c" });
        }
        let flags = if neg0(p.a) { FX_A_NEGZERO } else { 0 } | if p.a < 0.0 { FX_A_NEG } else { 0 };
        Ok(Self {
            c: c_u as i64,
            qa: (qa_g * scale) as i64,
            del: del as i64,
            ma,
            sa: ea - 16 - ge,
            gu,
            mb,
            sb: eb - 16 - u,
            u,
            flags,
        })
    }

    /// The c = 0 form (see `FX_C0`): exact when the terms stay below 2^52 units.
    fn check_c0(p: &Plane) -> Result<Self, &'static str> {
        let (ma, ea) = m16(p.a).ok_or("a not 16-bit")?;
        let (mb, eb) = m16(p.b).ok_or("b not 16-bit")?;
        let mut v = i32::MAX;
        if ma != 0 {
            v = v.min(ea - 16);
        }
        if mb != 0 {
            v = v.min(eb - 16);
        }
        if !(-900..=900).contains(&v) {
            return Err("c is 0 and a, b out of range");
        }
        let unit = pow2(v);
        let total = (p.a.abs() * (X2_MAX / 2.0 + 31.0) + p.b.abs() * X2_MAX / 2.0) / unit;
        if total.is_nan() || total >= pow2(52) {
            return Err("c is 0 and a, b far apart");
        }
        Ok(Self { ma, sa: ea - 16 - v, gu: ea - 15 - v, mb, sb: eb - 16 - v, u: v, flags: FX_C0, ..Default::default() })
    }

    /// The plane for the shader: in fixed point, or flagged as outside it.
    pub fn for_shader(p: &Plane) -> Self {
        Self::check(p).unwrap_or(Self { flags: FX_SOFT, ..Default::default() })
    }

    pub fn put(&self, out: &mut Vec<u8>) {
        out.extend(self.bytes());
    }

    /// The record as the shader reads it.
    pub fn bytes(&self) -> [u8; FX_BYTES] {
        let mut b = [0u8; FX_BYTES];
        for (i, v) in [self.c, self.qa, self.del].into_iter().enumerate() {
            b[8 * i..8 * i + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in [self.ma, self.sa, self.gu, self.mb, self.sb, self.u].into_iter().enumerate() {
            b[24 + 4 * i..28 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        b[48..52].copy_from_slice(&self.flags.to_le_bytes());
        b
    }
}
