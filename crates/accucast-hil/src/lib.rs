//! Hardware-in-the-loop harness.
//!
//! A *fixture* is a capture from a real Dreamcast taken by one of the KOS
//! test programs in `hil/tests/`. Render fixtures hold:
//!
//! * `pvr_regs.bin.zst` — `0x005F_8000..0x005F_A000` (registers, fog table,
//!   OL pointers, palette RAM) as seen right before `STARTRENDER`.
//! * `vram_pre.bin.zst` — 8 MB VRAM (64-bit path layout) right before
//!   `STARTRENDER`, with the render target cleared to zero.
//! * `vram_post.bin.zst` — 8 MB VRAM after the render completed.
//! * `meta.json` — free-form description.
//!
//! The ground truth for a renderer is: load `vram_pre` + `pvr_regs`, render,
//! and compare against `vram_post`.

pub mod diff;
pub mod dctool;
pub mod fb;
pub mod fixture;
pub mod tareplay;

pub use fixture::{Fixture, FixtureMeta};
