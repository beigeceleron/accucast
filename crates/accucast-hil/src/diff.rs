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
}

impl PixelDiff {
    pub fn is_identical(&self) -> bool {
        self.differing == 0
    }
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
