//! The console's PowerVR2 (CLX2): the Tile Accelerator model ([`ta`]), what the
//! renderer reads (registers as [`Config`], the region array and object lists
//! ([`objlist`]), polygon parameters ([`param`])), the chip's per-polygon setup
//! ([`isp`], [`tsp`]), framebuffer packing ([`fbw`]), and the Vulkan compute renderer
//! ([`prep`], [`render`]).
//!
//! The setup is written as the hardware was measured: IEEE double arithmetic with
//! explicit truncations. The renderer must equal that model bit for bit, so its
//! shaders compute in integer forms proven equal to it, and where those cannot hold a
//! value, in exact software doubles (`shaders/d64.glsl`, on 64-bit integers: GPUs such
//! as Intel Arc and Apple's have no f64), checked against the host's f64 by
//! `tests/d64.rs`.

pub mod fbw;
pub mod fx;
pub mod gpu;
pub mod isp;
pub mod objlist;
pub mod param;
pub mod prep;
pub mod probe;
pub mod render;
pub mod shaders;
pub mod system;
pub mod ta;
pub mod tile_budget;
pub mod timing;
pub mod tsp;
pub mod worker;

use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::vram::Vram;

/// A tile's side, in pixels.
pub const TILE: usize = 32;

/// Render state decoded from registers.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub param_base: u32,
    pub region_base: u32,
    pub region_type2: bool,
    pub bg_tag: u32,
    pub bg_depth: f32,
    pub pixel_center: bool,
    pub pt_alpha_ref: u32,
    pub cull_val: f32,
    /// `HALF_OFFSET` bit 2: texels are sampled at their centres.
    pub texel_center: bool,
    /// `ISP_FEED_CFG` bit 0: translucent lists are presorted (no autosort).
    pub presort: bool,
    /// `FPU_SHAD_SCALE` bit 8: cheap shadow mode, with the 8-bit scale.
    pub cheap_shadow: Option<u32>,
}

impl Config {
    pub fn from_regs(regs: RegDump<'_>) -> Self {
        Self {
            param_base: regs.get(r::PARAM_BASE) & 0x00F0_0000,
            region_base: regs.get(r::REGION_BASE) & 0x00FF_FFFC,
            region_type2: regs.get(r::FPU_PARAM_CFG) & (1 << 21) != 0,
            bg_tag: regs.get(r::ISP_BACKGND_T),
            bg_depth: f32::from_bits(regs.get(r::ISP_BACKGND_D) & 0xFFFF_FFF0),
            pixel_center: regs.get(r::HALF_OFFSET) & 1 != 0,
            pt_alpha_ref: regs.get(r::PT_ALPHA_REF) & 0xFF,
            cull_val: f32::from_bits(regs.get(r::FPU_CULL_VAL) & 0x7FFF_FFFF),
            texel_center: regs.get(r::HALF_OFFSET) & 4 != 0,
            presort: regs.get(r::ISP_FEED_CFG) & 1 != 0,
            cheap_shadow: {
                let v = regs.get(r::FPU_SHAD_SCALE);
                (v & 0x100 != 0).then_some(v & 0xFF)
            },
        }
    }

    /// The background polygon (`ISP_BACKGND_T`), at `ISP_BACKGND_D`.
    pub fn background(&self, vram: &Vram) -> param::Poly {
        let addr = self.param_base.wrapping_add(((self.bg_tag >> 3) & 0x1F_FFFF) * 4) & 0x7F_FFFF;
        let skip = (self.bg_tag >> 24) & 7;
        let shadow = self.bg_tag & (1 << 27) != 0;
        let mut p = param::read_poly(vram, addr, skip, shadow, self.cheap_shadow.is_none(), 3, None);
        for v in &mut p.verts[..3] {
            v.z = self.bg_depth;
        }
        p
    }
}


/// Homebrew's Vulkan loader and MoltenVK ICD (Apple silicon prefix), which a dlopen of
/// the bare name doesn't find when launched without `DYLD_FALLBACK_LIBRARY_PATH`.
#[cfg(target_os = "macos")]
pub const MACOS_VULKAN: &str = "/opt/homebrew/lib/libvulkan.1.dylib";
#[cfg(target_os = "macos")]
pub const MACOS_MOLTENVK_ICD: &str = "/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json";

/// Loads libvulkan: the system's search first, then (macOS) Homebrew's.
pub fn vk_entry() -> Result<ash::Entry, ash::LoadingError> {
    let e = unsafe { ash::Entry::load() };
    #[cfg(target_os = "macos")]
    if e.is_err() && std::path::Path::new(MACOS_VULKAN).exists() {
        return unsafe { ash::Entry::load_from(MACOS_VULKAN) };
    }
    e
}
