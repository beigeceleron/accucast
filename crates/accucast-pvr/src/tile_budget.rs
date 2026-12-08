//! Workgroup shared-memory layout for one workgroup of a 32x32 ISP/TSP tile (a tile is
//! 32 / ROWS workgroups of ROWS rows), as `shaders/render.comp` declares it (keep the
//! two in step). Autosort's per-polygon span masks live in a
//! storage buffer instead (`Scratch`), being unbounded.
//!
//! The ceiling is 32 KiB: Apple GPUs (via MoltenVK) and llvmpipe both report
//! `maxComputeSharedMemorySize = 32768`. The budget is checked at compile
//! time, so any change that overflows it fails the build. Rationale for
//! each buffer is in `docs/tile-smem-budget.md`.

pub const TILE_W: usize = 32;
pub const TILE_H: usize = 32;
pub const TILE_PIXELS: usize = TILE_W * TILE_H;
pub const SMEM_LIMIT: usize = 32 * 1024;

/// One entry per shared-memory array in the ISP/TSP shader.
pub struct SmemBuffer {
    pub name: &'static str,
    pub bytes: usize,
}

/// Tile rows per workgroup (`ROWS` in render.comp): the shared arrays are per
/// workgroup, so they hold this many rows of the tile.
pub const ROWS: usize = 8;

const fn per_sample(name: &'static str, bytes_per_sample: usize) -> SmemBuffer {
    SmemBuffer { name, bytes: bytes_per_sample * ROWS * TILE_W }
}

pub const LAYOUT: &[SmemBuffer] = &[
    // ISP: f32 depth (1/w) of the visible sample; compared on its top 27 bits (zkey).
    per_sample("isp_depth", 4),
    // ISP: the visible polygon (index into the frame's polygon records).
    per_sample("isp_tag", 4),
    // TSP: primary ARGB8888 tile accumulation buffer.
    per_sample("tsp_accum", 4),
    // TSP: secondary accumulation buffer (TSP src/dst select).
    per_sample("tsp_accum2", 4),
    // Span masks: one row mask per row for the polygon being drawn.
    SmemBuffer { name: "span_masks", bytes: ROWS * 4 },
    // Autosort: the most fragments any sample has (the number of blend steps).
    SmemBuffer { name: "max_fragments", bytes: 4 },
    // List entries staged for the samples: 32 entries x 15 vectors of 16 bytes.
    SmemBuffer { name: "staged_entries", bytes: 32 * 15 * 16 },
];

pub const fn total_bytes() -> usize {
    let mut i = 0;
    let mut t = 0;
    while i < LAYOUT.len() {
        t += LAYOUT[i].bytes;
        i += 1;
    }
    t
}

pub const TOTAL_BYTES: usize = total_bytes();
const _: () = assert!(TOTAL_BYTES <= SMEM_LIMIT, "tile shared memory exceeds 32 KiB MoltenVK ceiling");

#[cfg(test)]
mod tests {
    #[test]
    fn report() {
        for b in super::LAYOUT {
            println!("{:<16} {:>6} B", b.name, b.bytes);
        }
        println!("{:<16} {:>6} B of {} B", "total", super::TOTAL_BYTES, super::SMEM_LIMIT);
    }
}
