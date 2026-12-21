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

/// The console's controller ports, A to D.
pub const PORTS: usize = 4;

/// A port's letter.
pub fn letter(port: usize) -> char {
    (b'A' + port as u8) as char
}

/// The port a letter names, in either case.
pub fn port_of(letter: char) -> Option<usize> {
    "ABCD".find(letter.to_ascii_uppercase())
}

/// What is plugged into a controller port. Fixed while the console runs, as everything in
/// [`Options`]: the console is not told of a plug pulled or pushed in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Port {
    /// A controller.
    pub pad: bool,
    /// The VMU in the controller's first slot. With no controller there is no slot: it is
    /// kept (the menu shows it again when the controller comes back) and not plugged.
    pub vmu: Vmu,
}

impl Port {
    /// The VMU that is plugged in: the port's, if it has a controller to be in.
    pub fn plugged_vmu(&self) -> &Vmu {
        if self.pad { &self.vmu } else { &Vmu::None }
    }
}

/// Controllers in the first `pads` ports (`--pads`) and `vmu` in A1.
pub fn first_ports(pads: usize, vmu: Vmu) -> [Port; PORTS] {
    let mut ports: [Port; PORTS] = std::array::from_fn(|i| Port { pad: i < pads, vmu: Vmu::None });
    ports[0].vmu = vmu;
    ports
}

/// A VMU in a controller's first slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Vmu {
    #[default]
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

/// A program (a KOS ELF) started in place of what the disc holds: the boot ROM runs until it
/// first looks for a disc, then the program is entered as dcload would (`--elf`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// Read again at every boot, so a restart runs what was built last.
    pub elf: PathBuf,
    /// The host folder that is the program's `/pc` (`--pc-root`); `None`, the ELF's own.
    pub pc_root: Option<PathBuf>,
    /// Serve dcload's console and `/pc` (not `--no-dcload`).
    pub dcload: bool,
}

impl Program {
    /// The folder that is `/pc`.
    pub fn pc_root(&self) -> PathBuf {
        self.pc_root.clone().unwrap_or_else(|| {
            let elf = std::path::absolute(&self.elf).unwrap_or_else(|_| self.elf.clone());
            elf.parent().map(Into::into).unwrap_or_default()
        })
    }
}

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
    /// The program started in place of the disc's; `None`, the console boots its disc.
    pub program: Option<Program>,
    /// One of [`DRIVES`].
    pub drive: String,
    /// One of [`CORES`].
    pub core: String,
    /// The real-time clock's reading at power-on, in Unix seconds; `None`, the host's.
    pub clock: Option<u64>,
    /// Write the flash back to `flash` when the run ends, if the console changed it.
    pub save_flash: bool,
    /// What is plugged into ports A to D.
    pub ports: [Port; PORTS],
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
            program: None,
            drive: DRIVES[0].into(),
            core: core.into(),
            clock: None,
            save_flash: false,
            ports: first_ports(1, Vmu::None),
            net: Some(NET),
            video: None,
            replay: None,
        }
    }

    /// How many controllers are plugged in.
    pub fn pads(&self) -> usize {
        self.ports.iter().filter(|p| p.pad).count()
    }

    /// What differs from `other`, by the names the menu shows them under.
    pub fn changes(&self, other: &Options) -> Vec<&'static str> {
        let mut c = Vec::new();
        let mut differ = |d: bool, name| {
            if d {
                c.push(name);
            }
        };
        differ(self.disc != other.disc, tr!("changes.disc"));
        differ(self.program != other.program, tr!("changes.program"));
        differ(self.bios != other.bios, tr!("changes.bios"));
        differ(self.flash != other.flash, tr!("changes.flash"));
        differ(self.drive != other.drive, tr!("changes.drive"));
        differ(self.core != other.core, tr!("changes.core"));
        differ(self.clock != other.clock, tr!("changes.clock"));
        differ(self.save_flash != other.save_flash, tr!("changes.save_flash"));
        let pads = |o: &Options| o.ports.clone().map(|p| p.pad);
        let vmus = |o: &Options| o.ports.clone().map(|p| p.plugged_vmu().clone());
        differ(pads(self) != pads(other), tr!("changes.controllers"));
        differ(vmus(self) != vmus(other), tr!("changes.vmu"));
        differ(self.net != other.net, tr!("changes.network"));
        differ(self.video != other.video, tr!("changes.recording"));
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

    /// `/pc` is the ELF's own folder, however the ELF is named, unless another is given.
    #[test]
    fn a_programs_pc() {
        let p = |elf: &str, root: Option<&str>| Program { elf: elf.into(), pc_root: root.map(Into::into), dcload: true }.pc_root();
        assert_eq!(p("test.elf", None), std::env::current_dir().unwrap());
        assert_eq!(p("build/test.elf", None), std::env::current_dir().unwrap().join("build"));
        assert_eq!(p("test.elf", Some("assets")), PathBuf::from("assets"));
    }

    #[test]
    fn changes_are_named() {
        let a = Options::no_disc("ref");
        assert!(a.changes(&a.clone()).is_empty());
        let mut b = a.clone();
        b.disc = Some("game.gdi".into());
        b.core = "fast".into();
        b.net = None;
        let changed = [tr!("changes.disc"), tr!("changes.core"), tr!("changes.network")];
        assert_eq!(a.changes(&b), changed);
        assert_eq!(b.changes(&a), changed);
    }

    #[test]
    fn ports_and_their_vmus() {
        let p = first_ports(2, Vmu::Blank);
        assert_eq!(p.clone().map(|p| p.pad), [true, true, false, false]);
        assert_eq!(p.clone().map(|p| p.vmu), [Vmu::Blank, Vmu::None, Vmu::None, Vmu::None]);
        // A VMU needs a controller to be in; the choice is kept all the same.
        let none = first_ports(0, Vmu::Blank);
        assert_eq!((none[0].plugged_vmu(), &none[0].vmu), (&Vmu::None, &Vmu::Blank));
        assert_eq!(p[0].plugged_vmu(), &Vmu::Blank);
        assert_eq!((letter(0), letter(3), port_of('b'), port_of('D'), port_of('E')), ('A', 'D', Some(1), Some(3), None));
        let mut a = Options::no_disc("ref");
        assert_eq!(a.pads(), 1);
        let mut b = a.clone();
        b.ports[2].pad = true;
        assert_eq!((b.pads(), a.changes(&b)), (2, vec![tr!("changes.controllers")]));
        b.ports[2].vmu = Vmu::Blank;
        assert_eq!(a.changes(&b), [tr!("changes.controllers"), tr!("changes.vmu")]);
        // One not plugged in is no change to the console.
        a.ports[3].vmu = Vmu::Blank;
        b.ports = a.ports.clone();
        b.ports[3].vmu = Vmu::None;
        assert!(a.changes(&b).is_empty());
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
