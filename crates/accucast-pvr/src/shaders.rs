//! SPIR-V built from `shaders/` by `build.rs`.

pub const D64TEST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/d64test.spv"));
pub const RENDER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/render.spv"));
/// render.comp with the software doubles (`SOFT`).
pub const RENDER_SOFT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/render_soft.spv"));
pub const F24TEST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/f24test.spv"));
pub const TSPTEST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/tsptest.spv"));
/// The ISP in software doubles for the list entries with a slot (prep.rs).
pub const ISP_SOFT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/isp_soft.spv"));
