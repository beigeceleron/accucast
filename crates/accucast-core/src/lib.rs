//! Dreamcast system core.
//!
//! Phase 1 contents are the hardware definitions shared by every other crate:
//! the VRAM model (with the 32-bit/64-bit bus interleave) and the PowerVR2
//! register map. The SH-4 core ([`sh4`]) has its decoder and interpreter;
//! the Holly arbiter, GD-ROM, Maple and AICA arrive in phases 4-5.
#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(not(feature = "std"))]
extern crate alloc;

#[cfg(feature = "std")]
pub mod aica;
#[cfg(feature = "std")]
pub mod bba;
mod bba_pci;
#[cfg(feature = "std")]
pub mod bios;
#[cfg(feature = "std")]
pub mod dcload;
#[cfg(feature = "std")]
pub mod display;
#[cfg(feature = "std")]
pub mod elf;
#[cfg(feature = "std")]
pub mod gdrom;
#[cfg(feature = "std")]
pub mod machine;
#[cfg(feature = "std")]
pub mod maple;
#[cfg(feature = "std")]
pub mod memmap;
pub mod holly;
pub mod pvr_dma;
pub mod pvr_regs;
pub mod spg;
pub mod state;
#[cfg(feature = "std")]
pub mod flash;
pub mod rtc;
#[cfg(feature = "std")]
pub mod sh4;
pub mod vram;

/// Where what the repository does not hold is found: the toolchains (`toolchains/`),
/// KallistiOS (`kos/`), dcload-ip, reference sources (`refs/`) and the console's own
/// boot ROM and flash dumps (`bios/`). `ACCUCAST_DEPS`, by default the folder that
/// holds the repository.
pub fn deps_dir() -> std::path::PathBuf {
    std::env::var_os("ACCUCAST_DEPS")
        .map(Into::into)
        .unwrap_or_else(|| {
            let d = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."));
            d.canonicalize().unwrap_or_else(|_| d.to_path_buf())
        })
}
