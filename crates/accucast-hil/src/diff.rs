//! Byte- and pixel-level comparison of emulator output against hardware.

use crate::fb::FbLayout;
use std::fmt;

#[derive(Debug, Default, Clone)]
pub struct ByteDiff {
    pub total: usize,
    pub differing: usize,
    /// First few mismatches: (offset, expected, actual).
    pub first: Vec<(usize, u8, u8)>,
}

impl ByteDiff {
    pub fn is_identical(&self) -> bool {
        self.differing == 0
    }
}

pub fn diff_bytes(expected: &[u8], actual: &[u8], max_report: usize) -> ByteDiff {
    let mut d = ByteDiff { total: expected.len().max(actual.len()), ..Default::default() };
    for i in 0..d.total {
        let (e, a) = (expected.get(i).copied(), actual.get(i).copied());
        if e != a {
            d.differing += 1;
            if d.first.len() < max_report {
                d.first.push((i, e.unwrap_or(0), a.unwrap_or(0)));
            }
        }
    }
    d
}

impl fmt::Display for ByteDiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{} / {} bytes differ", self.differing, self.total)?;
        for (o, e, a) in &self.first {
            writeln!(f, "  @{o:#08x}: expected {e:02x}, got {a:02x}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone)]
pub struct PixelDiff {
    pub width: u32,
    pub height: u32,
    pub differing: usize,
    pub max_channel_delta: u8,
    /// First few mismatches: (x, y, expected RGBA, actual RGBA).
    pub first: Vec<(u32, u32, [u8; 4], [u8; 4])>,
    /// Bounding box of differing pixels (x0, y0, x1, y1), inclusive.
    pub bbox: Option<(u32, u32, u32, u32)>,
    /// Perceptual difference of the RGB (CIEDE2000, sRGB, D65) over differing pixels:
    /// the largest, the sum (for a mean over the image), and how many pixels are
    /// above 1.0 (just noticeable) and above 2.3.
    pub de_max: f64,
    pub de_sum: f64,
    pub de_over_1: usize,
    pub de_over_2_3: usize,
}

impl PixelDiff {
    pub fn is_identical(&self) -> bool {
        self.differing == 0
    }
}

/// A render against the console's own variation: `samples` are the console's
/// framebuffers for the same render in several runs (RGBA8, the first the fixture's).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Variation {
    /// Runs compared.
    pub samples: usize,
    /// Pixels where the console's runs disagree among themselves.
    pub unstable: usize,
    /// Pixels where the render matches none of the runs.
    pub outside: usize,
    /// Of those, pixels where every run agreed (the render is wrong where the console
    /// repeats itself).
    pub stable_outside: usize,
}

impl Variation {
    /// Every pixel is one the console produced in some run.
    pub fn within(&self) -> bool {
        self.outside == 0
    }
}

/// Compare `actual` (RGBA8) with the console's runs `samples` pixel by pixel.
pub fn variation(samples: &[&[u8]], actual: &[u8]) -> Variation {
    let mut v = Variation { samples: samples.len(), ..Default::default() };
    for (i, pa) in actual.chunks_exact(4).enumerate() {
        let at = |s: &[u8]| -> [u8; 4] { s[i * 4..i * 4 + 4].try_into().unwrap() };
        let first = at(samples[0]);
        let stable = samples.iter().all(|s| at(s) == first);
        v.unstable += usize::from(!stable);
        if !samples.iter().any(|s| at(s) == pa) {
            v.outside += 1;
            v.stable_outside += usize::from(stable);
        }
    }
    v
}

/// Compare the framebuffer described by `layout` in two VRAM images.
pub fn diff_framebuffer(layout: &FbLayout, expected_vram: &[u8], actual_vram: &[u8], max_report: usize) -> anyhow::Result<PixelDiff> {
    let e = layout.decode_rgba8(expected_vram)?;
    let a = layout.decode_rgba8(actual_vram)?;
    let mut d = PixelDiff { width: layout.width, height: layout.height, ..Default::default() };
    for (i, (pe, pa)) in e.chunks_exact(4).zip(a.chunks_exact(4)).enumerate() {
        if pe != pa {
            let (x, y) = ((i as u32) % layout.width, (i as u32) / layout.width);
            d.differing += 1;
            let delta = pe.iter().zip(pa).map(|(p, q)| p.abs_diff(*q)).max().unwrap();
            d.max_channel_delta = d.max_channel_delta.max(delta);
            let de = delta_e00([pe[0], pe[1], pe[2]], [pa[0], pa[1], pa[2]]);
            d.de_max = d.de_max.max(de);
            d.de_sum += de;
            d.de_over_1 += usize::from(de > 1.0);
            d.de_over_2_3 += usize::from(de > 2.3);
            d.bbox = Some(match d.bbox {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
            if d.first.len() < max_report {
                d.first.push((x, y, pe.try_into().unwrap(), pa.try_into().unwrap()));
            }
        }
    }
    Ok(d)
}

/// sRGB (8-bit) to CIELAB (D65).
fn lab(c: [u8; 3]) -> [f64; 3] {
    let lin = |v: u8| {
        let v = v as f64 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let (r, g, b) = (lin(c[0]), lin(c[1]), lin(c[2]));
    let x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = (0.0193339 * r + 0.1191920 * g + 0.9503041 * b) / 1.08883;
    let f = |t: f64| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIEDE2000 colour difference of two sRGB colours (k_L = k_C = k_H = 1).
pub fn delta_e00(c1: [u8; 3], c2: [u8; 3]) -> f64 {
    if c1 == c2 {
        return 0.0;
    }
    delta_e00_lab(lab(c1), lab(c2))
}

/// CIEDE2000 of two CIELAB colours.
fn delta_e00_lab([l1, a1, b1]: [f64; 3], [l2, a2, b2]: [f64; 3]) -> f64 {
    let cb = ((a1 * a1 + b1 * b1).sqrt() + (a2 * a2 + b2 * b2).sqrt()) / 2.0;
    let g = 0.5 * (1.0 - (cb.powi(7) / (cb.powi(7) + 25f64.powi(7))).sqrt());
    let (a1p, a2p) = ((1.0 + g) * a1, (1.0 + g) * a2);
    let (c1p, c2p) = ((a1p * a1p + b1 * b1).sqrt(), (a2p * a2p + b2 * b2).sqrt());
    let hue = |b: f64, a: f64| if b == 0.0 && a == 0.0 { 0.0 } else { b.atan2(a).to_degrees().rem_euclid(360.0) };
    let (h1, h2) = (hue(b1, a1p), hue(b2, a2p));
    let dl = l2 - l1;
    let dc = c2p - c1p;
    let dh = if c1p * c2p == 0.0 {
        0.0
    } else if (h2 - h1).abs() <= 180.0 {
        h2 - h1
    } else if h2 - h1 > 180.0 {
        h2 - h1 - 360.0
    } else {
        h2 - h1 + 360.0
    };
    let dhh = 2.0 * (c1p * c2p).sqrt() * (dh / 2.0).to_radians().sin();
    let lb = (l1 + l2) / 2.0;
    let cbp = (c1p + c2p) / 2.0;
    let hb = if c1p * c2p == 0.0 {
        h1 + h2
    } else if (h1 - h2).abs() <= 180.0 {
        (h1 + h2) / 2.0
    } else if h1 + h2 < 360.0 {
        (h1 + h2 + 360.0) / 2.0
    } else {
        (h1 + h2 - 360.0) / 2.0
    };
    let t = 1.0 - 0.17 * (hb - 30.0).to_radians().cos() + 0.24 * (2.0 * hb).to_radians().cos() + 0.32 * (3.0 * hb + 6.0).to_radians().cos()
        - 0.20 * (4.0 * hb - 63.0).to_radians().cos();
    let dth = 30.0 * (-((hb - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cbp.powi(7) / (cbp.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (lb - 50.0).powi(2) / (20.0 + (lb - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cbp;
    let sh = 1.0 + 0.015 * cbp * t;
    let rt = -(2.0 * dth).to_radians().sin() * rc;
    let (ql, qc, qh) = (dl / sl, dc / sc, dhh / sh);
    (ql * ql + qc * qc + qh * qh + rt * qc * qh).sqrt()
}

/// A CIEDE2000 heat map: matching pixels dimmed grey; differing ones from blue (just
/// above 0) through green (1, just noticeable) and yellow (2.3) to red (5 and above).
pub fn delta_e_image(layout: &FbLayout, expected_vram: &[u8], actual_vram: &[u8]) -> anyhow::Result<Vec<u8>> {
    let e = layout.decode_rgba8(expected_vram)?;
    let a = layout.decode_rgba8(actual_vram)?;
    Ok(e.chunks_exact(4)
        .zip(a.chunks_exact(4))
        .flat_map(|(pe, pa)| {
            if pe == pa {
                let l = ((pe[0] as u32 * 2 + pe[1] as u32 * 5 + pe[2] as u32) / 32) as u8;
                return [l, l, l, 255];
            }
            let de = delta_e00([pe[0], pe[1], pe[2]], [pa[0], pa[1], pa[2]]);
            let stops: [(f64, [f64; 3]); 4] = [(0.0, [0.0, 80.0, 255.0]), (1.0, [0.0, 220.0, 0.0]), (2.3, [255.0, 230.0, 0.0]), (5.0, [255.0, 0.0, 0.0])];
            let mut c = stops[3].1;
            for w in stops.windows(2) {
                if de <= w[1].0 {
                    let t = (de - w[0].0) / (w[1].0 - w[0].0);
                    c = std::array::from_fn(|i| w[0].1[i] + t * (w[1].1[i] - w[0].1[i]));
                    break;
                }
            }
            [c[0] as u8, c[1] as u8, c[2] as u8, 255]
        })
        .collect())
}

/// Visualise a pixel diff: matching pixels dimmed, mismatches in magenta.
pub fn diff_image(layout: &FbLayout, expected_vram: &[u8], actual_vram: &[u8]) -> anyhow::Result<Vec<u8>> {
    let e = layout.decode_rgba8(expected_vram)?;
    let a = layout.decode_rgba8(actual_vram)?;
    Ok(e.chunks_exact(4)
        .zip(a.chunks_exact(4))
        .flat_map(|(pe, pa)| if pe == pa { [pe[0] / 4, pe[1] / 4, pe[2] / 4, 255] } else { [255, 0, 255, 255] })
        .collect())
}

impl fmt::Display for PixelDiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{} / {} pixels differ (max channel delta {}, bbox {:?})",
            self.differing,
            self.width * self.height,
            self.max_channel_delta,
            self.bbox
        )?;
        for (x, y, e, a) in &self.first {
            writeln!(f, "  ({x},{y}): expected {e:?}, got {a:?}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sharma, Wu and Dalal's CIEDE2000 test pairs, from Lab: checks the formula part.
    #[test]
    fn delta_e00_reference_points() {
        assert_eq!(delta_e00([10, 20, 30], [10, 20, 30]), 0.0);
        // Black vs white is 100 in this metric.
        assert!((delta_e00([0, 0, 0], [255, 255, 255]) - 100.0).abs() < 0.01);
        // Pairs from Sharma, Wu and Dalal (2005), table 1.
        for (p, q, want) in [
            ([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485], 2.0425),
            ([50.0, 2.5, 0.0], [50.0, 0.0, -2.5], 4.3065),
            ([50.0, 2.5, 0.0], [73.0, 25.0, -18.0], 27.1492),
            ([50.0, -0.001, 2.49], [50.0, 0.0009, -2.4900], 4.8045),
            ([60.2574, -34.0099, 36.2677], [60.4626, -34.1751, 39.4387], 1.2644),
            ([2.0776, 0.0795, -1.1350], [0.9033, -0.0636, -0.5514], 0.9082),
        ] {
            let d = delta_e00_lab(p, q);
            assert!((d - want).abs() < 1e-4, "{p:?} {q:?}: {d} want {want}");
        }
    }
}
