// Which truncated multiplier gives the console's FIPR products? Labels: (ma, mb, plus) where
// plus = the console's product is one unit (2^20) above the exact product cut at bit 20.
// Model: product' = sum of partial products with bits below column t dropped, + C;
// console unit = product' >> 20. plus <=> (product' >> 20) > (exact >> 20).
use std::fs;
fn array_pp(a: u64, b: u64, t: u32) -> i64 {
    let mut s = 0u64;
    for i in 0..24 {
        if b >> i & 1 == 1 {
            s += ((a << i) >> t) << t;
        }
    }
    s as i64
}
// Radix-4 Booth on b, a the multiplicand; each partial product (a negative one as
// -(k*a) exactly, or as its ones' complement without the +1) truncated below column t.
fn booth_pp(a: u64, b: u64, t: u32, exact_neg: bool) -> i64 {
    let (a, b) = (a as i64, b as i64);
    let mut s: i64 = 0;
    for i in (0..26).step_by(2) {
        let bm1 = if i == 0 { 0 } else { (b >> (i - 1)) & 1 };
        let d = ((b >> i) & 1) + bm1 - 2 * ((b >> (i + 1)) & 1);
        if d == 0 {
            continue;
        }
        let mag = d.abs() * a;
        let pp = if d > 0 { mag << i } else if exact_neg { -(mag << i) } else { !(mag << i) };
        s += (pp >> t) << t;
    }
    s
}
fn main() {
    let txt = fs::read_to_string("/tmp/claude-1000/s/226430395680/scratchpad/band1.lab").unwrap();
    let pts: Vec<(u64, u64, bool)> = txt
        .lines()
        .map(|l| {
            let v: Vec<u64> = l.split(' ').map(|x| x.parse().unwrap()).collect();
            (v[0], v[1], v[2] == 1)
        })
        .collect();
    let sample: Vec<_> = pts.iter().step_by(10).copied().collect();
    let mut best = vec![];
    for t in 6..21u32 {
        for kind in 0..6 {
            let f = |a: u64, b: u64| -> i64 {
                match kind {
                    0 => array_pp(a, b, t),
                    1 => array_pp(b, a, t),
                    2 => booth_pp(a, b, t, true),
                    3 => booth_pp(a, b, t, false),
                    4 => booth_pp(b, a, t, true),
                    _ => booth_pp(b, a, t, false),
                }
            };
            let fv: Vec<(i64, i64, bool)> = sample.iter().map(|&(a, b, pl)| (f(a, b), (a * b) as i64 >> 20, pl)).collect();
            for c in (0..(1i64 << 21)).step_by(1 << 11) {
                let ok = fv.iter().filter(|&&(v, q, pl)| ((v + c) >> 20 > q) == pl).count();
                best.push((ok, t, kind, c));
            }
        }
    }
    best.sort();
    let n = sample.len();
    for b in best.iter().rev().take(12) {
        println!("{:.4} t={} kind={} C={:#x}", b.0 as f64 / n as f64, b.1, b.2, b.3);
    }
}
