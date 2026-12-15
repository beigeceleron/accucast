//! What a console is booted with: the settings `boot`'s flags give, and the window's menu
//! edits ([`crate::gui`]). Every one of them is fixed while the console runs (a disc image,
//! a boot ROM, a CPU core, a clock reading at power-on, what is plugged in), so the menu
//! changes them by booting the console again with the new ones.
//!
//! The developer's flags (`--max-steps`, `--seconds`, `--trace`, `--dump-ram`, `--gdb`) are
//! not here: they stay on the command line.

use crate::encoders::{AudioCodec, Codec, Quality};
use anyhow::{Context, Result};
use std::net::Ipv4Addr;
use std::path::PathBuf;

/// The CPU cores `--core` takes.
pub const CORES: [&str; 3] = ["ref", "block", "fast"];

/// The core when none is named: `fast` where there is generated code for the host's
/// processor (x86-64 and AArch64), the interpreter anywhere else. The cores agree step for step, so
/// the fastest the host can run is the one to use.
pub const DEFAULT_CORE: &str = if cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) { "fast" } else { "ref" };

/// The drive profiles `--drive` takes.
pub const DRIVES: [&str; 4] = accucast_core::gdrom::Profile::NAMES;

/// Where the host address the Broadband Adapter's network is reached at defaults to.
pub const NET: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

/// A VMU in port A's first slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Vmu {
    None,
    /// A freshly formatted card, thrown away afterwards.
    Blank,
    /// The card in this image, read if it exists and written back when the program changed
    /// it (or it did not exist).
    Card(PathBuf),
}

impl Vmu {
    /// `--vmu` and `--vmu-blank` (`--vmu` wins: given both, the card is the file's).
    pub fn from_flags(vmu: Option<PathBuf>, blank: bool) -> Self {
        match (vmu, blank) {
            (Some(p), _) => Vmu::Card(p),
            (None, true) => Vmu::Blank,
            (None, false) => Vmu::None,
        }
    }
}

/// A recording of what the console shows and plays, from power-on (`video.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Video {
    pub path: PathBuf,
    /// The whole visible raster, the border included.
    pub border: bool,
    /// The canvas each picture is centred on.
    pub size: (usize, usize),
    pub mode: VideoMode,
    /// The sound's codec; `None`, the mode's ([`VideoMode::audio`]).
    pub audio: Option<AudioCodec>,
}

impl Video {
    /// The sound's codec.
    pub fn audio(&self) -> AudioCodec {
        self.audio.unwrap_or(self.mode.audio())
    }
}

/// How a recording is encoded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VideoMode {
    /// H.264 in software (libx264, CRF 16), at the canvas's size.
    #[default]
    Standard,
    /// Every pixel kept (libx264rgb, QP 0, RGB), at the canvas's size: a file to edit,
    /// scale or encode again as wanted. FLAC sound unless another is asked for.
    Lossless,
    /// Straight to the final file through a hardware encoder ([`crate::encoders`]).
    Direct(Direct),
}

impl VideoMode {
    /// The sound's codec unless another is asked for.
    pub fn audio(&self) -> AudioCodec {
        match self {
            VideoMode::Lossless => AudioCodec::Flac,
            _ => AudioCodec::Aac,
        }
    }
}

/// A recording through a hardware encoder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Direct {
    /// `--video-encoder`'s spec (`h264_vaapi`, `hevc_vaapi:/dev/dri/renderD129`); `None`,
    /// the first that works for `codec`.
    pub encoder: Option<String>,
    /// The codec `auto` looks for; with an encoder named, the one it must make.
    pub codec: Option<Codec>,
    pub quality: Quality,
    /// The canvas scaled up this many times (1-4), nearest neighbour: 3 makes 640x480
    /// 1920x1440, which video sites show at 60 frames a second.
    pub scale: u32,
}

/// The modes `--video-mode` takes.
pub const VIDEO_MODES: [&str; 3] = ["standard", "lossless", "direct"];

/// Everything a boot is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// The boot ROM image (2 MB).
    pub bios: PathBuf,
    /// The console's flash image (128 KB).
    pub flash: PathBuf,
    /// The disc in the drive: a `.gdi`, a `.cdi`, or a directory with `disc.txt`; `None`,
    /// no disc (the boot ROM shows its own menu).
    pub disc: Option<PathBuf>,
    /// One of [`DRIVES`].
    pub drive: String,
    /// One of [`CORES`].
    pub core: String,
    /// The real-time clock's reading at power-on, in Unix seconds; `None`, the host's.
    pub clock: Option<u64>,
    /// Write the flash back to `flash` when the run ends, if the console changed it.
    pub save_flash: bool,
    /// Controllers in ports A, B, ... (0-4).
    pub pads: usize,
    pub vmu: Vmu,
    /// The Broadband Adapter, reached at this host address; `None`, no adapter.
    pub net: Option<Ipv4Addr>,
    pub video: Option<Video>,
    /// An input recording this boot plays. Not a setting: never kept, and not in the menu's
    /// form.
    pub replay: Option<Replay>,
}

/// An input recording to play from where it starts (`crate::recording::replay_of`): what
/// its header says besides the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    /// The script (`--input`).
    pub input: PathBuf,
    /// The console's state where the recording starts, for one not made from power-on
    /// (`--load-state`).
    pub state: Option<PathBuf>,
    /// `--refresh-phase` and `--aica-phase`.
    pub phases: (u64, u64),
}

impl Options {
    /// `boot`'s defaults, with no disc: what the window starts from when nothing was asked
    /// for on the command line.
    pub fn no_disc(core: &str) -> Self {
        Self {
            bios: default_bios(),
            flash: default_flash(),
            disc: None,
            drive: DRIVES[0].into(),
            core: core.into(),
            clock: None,
            save_flash: false,
            pads: 1,
            vmu: Vmu::None,
            net: Some(NET),
            video: None,
            replay: None,
        }
    }

    /// What differs from `other`, by the names the menu shows them under.
    pub fn changes(&self, other: &Options) -> Vec<&'static str> {
        let mut c = Vec::new();
        let mut differ = |d: bool, name| {
            if d {
                c.push(name);
            }
        };
        differ(self.disc != other.disc, "disc");
        differ(self.bios != other.bios, "boot ROM");
        differ(self.flash != other.flash, "flash");
        differ(self.drive != other.drive, "drive");
        differ(self.core != other.core, "CPU core");
        differ(self.clock != other.clock, "clock");
        differ(self.save_flash != other.save_flash, "save flash");
        differ(self.pads != other.pads, "controllers");
        differ(self.vmu != other.vmu, "VMU");
        differ(self.net != other.net, "network");
        differ(self.video != other.video, "recording");
        c
    }
}

/// Where the console's own files are looked for when no path is given: `bios/` in the
/// current directory first, then the folder `$DC_BIOS_DIR` names. A file in neither is
/// named as `bios/<name>`, so the error says where it was expected. They are the user's
/// own dumps and never committed.
fn bios_file(name: &str) -> PathBuf {
    let here = PathBuf::from("bios").join(name);
    if here.exists() {
        return here;
    }
    match std::env::var_os("DC_BIOS_DIR").map(|d| PathBuf::from(d).join(name)) {
        Some(there) if there.exists() => there,
        _ => here,
    }
}

/// The boot ROM image, `dc_boot.bin` ([`bios_file`]).
pub fn default_bios() -> PathBuf {
    bios_file("dc_boot.bin")
}

/// The disc in the drive: `dcload-ip-cd`, the dcload-ip image the HIL console's GDemu
/// serves (`hil/tests/gd_dump`), beside the boot ROM ([`bios_file`]).
pub fn default_disc() -> PathBuf {
    bios_file("dcload-ip-cd")
}

/// The console's flash (settings, region, ID), `dc_flash.bin`: the user's own dump
/// (`hil/tests/flash_dump`), beside the boot ROM ([`bios_file`]).
pub fn default_flash() -> PathBuf {
    bios_file("dc_flash.bin")
}

/// `WxH`, or the default canvas for a recording.
pub fn parse_size(s: Option<&str>, border: bool) -> Result<(usize, usize)> {
    let Some(s) = s else { return Ok(if border { (720, 480) } else { (640, 480) }) };
    let (w, h) = s.split_once('x').context("--video-size is WxH, e.g. 640x480")?;
    let (w, h): (usize, usize) = (w.trim().parse()?, h.trim().parse()?);
    anyhow::ensure!(w > 0 && h > 0 && w % 2 == 0 && h % 2 == 0, "--video-size: even, non-zero sides (H.264's 4:2:0)");
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vmu_flags() {
        assert_eq!(Vmu::from_flags(None, false), Vmu::None);
        assert_eq!(Vmu::from_flags(None, true), Vmu::Blank);
        assert_eq!(Vmu::from_flags(Some("a.bin".into()), false), Vmu::Card("a.bin".into()));
        assert_eq!(Vmu::from_flags(Some("a.bin".into()), true), Vmu::Card("a.bin".into()));
    }

    #[test]
    fn changes_are_named() {
        let a = Options::no_disc("ref");
        assert!(a.changes(&a.clone()).is_empty());
        let mut b = a.clone();
        b.disc = Some("game.gdi".into());
        b.core = "fast".into();
        b.net = None;
        assert_eq!(a.changes(&b), ["disc", "CPU core", "network"]);
        assert_eq!(b.changes(&a), ["disc", "CPU core", "network"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size(None, false).unwrap(), (640, 480));
        assert_eq!(parse_size(None, true).unwrap(), (720, 480));
        assert_eq!(parse_size(Some("1280x960"), false).unwrap(), (1280, 960));
        assert!(parse_size(Some("641x480"), false).is_err());
        assert!(parse_size(Some("640"), false).is_err());
        assert!(parse_size(Some("0x480"), false).is_err());
    }
}
