//! PowerVR2 (CLX2) register map, as offsets from `0x005F_8000`.
//!
//! Names follow the Sega/Katana documentation as used by KallistiOS and MAME
//! `powervr2.cpp`.

/// Base of the PVR register block (P2 uncached alias is `0xA05F_8000`).
pub const PVR_REG_BASE: u32 = 0x005F_8000;
/// Bytes captured by HIL register dumps: core regs, fog table, OL pointers
/// and palette RAM (`0x005F_8000..0x005F_A000`).
pub const PVR_REG_DUMP_SIZE: usize = 0x2000;

pub const ID: u32 = 0x000;
pub const REVISION: u32 = 0x004;
pub const SOFTRESET: u32 = 0x008;
pub const STARTRENDER: u32 = 0x014;
pub const TEST_SELECT: u32 = 0x018;
pub const PARAM_BASE: u32 = 0x020;
pub const REGION_BASE: u32 = 0x02C;
pub const SPAN_SORT_CFG: u32 = 0x030;
pub const VO_BORDER_COL: u32 = 0x040;
pub const FB_R_CTRL: u32 = 0x044;
pub const FB_W_CTRL: u32 = 0x048;
pub const FB_W_LINESTRIDE: u32 = 0x04C;
pub const FB_R_SOF1: u32 = 0x050;
pub const FB_R_SOF2: u32 = 0x054;
pub const FB_R_SIZE: u32 = 0x05C;
pub const FB_W_SOF1: u32 = 0x060;
pub const FB_W_SOF2: u32 = 0x064;
pub const FB_X_CLIP: u32 = 0x068;
pub const FB_Y_CLIP: u32 = 0x06C;
pub const FPU_SHAD_SCALE: u32 = 0x074;
pub const FPU_CULL_VAL: u32 = 0x078;
pub const FPU_PARAM_CFG: u32 = 0x07C;
pub const HALF_OFFSET: u32 = 0x080;
pub const FPU_PERP_VAL: u32 = 0x084;
pub const ISP_BACKGND_D: u32 = 0x088;
pub const ISP_BACKGND_T: u32 = 0x08C;
pub const ISP_FEED_CFG: u32 = 0x098;
pub const SDRAM_REFRESH: u32 = 0x0A0;
pub const SDRAM_ARB_CFG: u32 = 0x0A4;
pub const SDRAM_CFG: u32 = 0x0A8;
pub const FOG_COL_RAM: u32 = 0x0B0;
pub const FOG_COL_VERT: u32 = 0x0B4;
pub const FOG_DENSITY: u32 = 0x0B8;
pub const FOG_CLAMP_MAX: u32 = 0x0BC;
pub const FOG_CLAMP_MIN: u32 = 0x0C0;
pub const SPG_TRIGGER_POS: u32 = 0x0C4;
pub const SPG_HBLANK_INT: u32 = 0x0C8;
pub const SPG_VBLANK_INT: u32 = 0x0CC;
pub const SPG_CONTROL: u32 = 0x0D0;
pub const SPG_HBLANK: u32 = 0x0D4;
pub const SPG_LOAD: u32 = 0x0D8;
pub const SPG_VBLANK: u32 = 0x0DC;
pub const SPG_WIDTH: u32 = 0x0E0;
pub const TEXT_CONTROL: u32 = 0x0E4;
pub const VO_CONTROL: u32 = 0x0E8;
pub const VO_STARTX: u32 = 0x0EC;
pub const VO_STARTY: u32 = 0x0F0;
pub const SCALER_CTL: u32 = 0x0F4;
pub const PAL_RAM_CTRL: u32 = 0x108;
pub const SPG_STATUS: u32 = 0x10C;
pub const FB_BURSTCTRL: u32 = 0x110;
pub const FB_C_SOF: u32 = 0x114;
pub const Y_COEFF: u32 = 0x118;
pub const PT_ALPHA_REF: u32 = 0x11C;
pub const TA_OL_BASE: u32 = 0x124;
pub const TA_ISP_BASE: u32 = 0x128;
pub const TA_OL_LIMIT: u32 = 0x12C;
pub const TA_ISP_LIMIT: u32 = 0x130;
pub const TA_NEXT_OPB: u32 = 0x134;
pub const TA_ISP_CURRENT: u32 = 0x138;
pub const TA_GLOB_TILE_CLIP: u32 = 0x13C;
pub const TA_ALLOC_CTRL: u32 = 0x140;
pub const TA_LIST_INIT: u32 = 0x144;
pub const TA_YUV_TEX_BASE: u32 = 0x148;
pub const TA_YUV_TEX_CTRL: u32 = 0x14C;
pub const TA_YUV_TEX_CNT: u32 = 0x150;
pub const TA_LIST_CONT: u32 = 0x160;
pub const TA_NEXT_OPB_INIT: u32 = 0x164;
pub const FOG_TABLE: u32 = 0x200; // 128 x u32
pub const TA_OL_POINTERS: u32 = 0x600; // 600 x u32, read-only debug
pub const PALETTE_RAM: u32 = 0x1000; // 1024 x u32

/// Value of the `ID` register on retail hardware.
pub const HOLLY_PVR_ID: u32 = 0x17FD_11DB;

/// Little-endian view over a raw register dump.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub struct RegDump<'a>(pub &'a [u8]);

impl RegDump<'_> {
    pub fn get(&self, offset: u32) -> u32 {
        let o = offset as usize;
        u32::from_le_bytes(self.0[o..o + 4].try_into().unwrap())
    }
}

/// Framebuffer write pixel formats (`FB_W_CTRL.fb_packmode`, bits 2:0).
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbPackMode {
    Krgb0555,
    Rgb565,
    Argb4444,
    Argb1555,
    Rgb888,
    Krgb0888,
    Argb8888,
    Reserved,
}

impl FbPackMode {
    pub fn from_fb_w_ctrl(v: u32) -> Self {
        match v & 7 {
            0 => Self::Krgb0555,
            1 => Self::Rgb565,
            2 => Self::Argb4444,
            3 => Self::Argb1555,
            4 => Self::Rgb888,
            5 => Self::Krgb0888,
            6 => Self::Argb8888,
            _ => Self::Reserved,
        }
    }

    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgb888 => 3,
            Self::Krgb0888 | Self::Argb8888 => 4,
            _ => 2,
        }
    }
}
