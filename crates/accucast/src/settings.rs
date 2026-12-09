//! The window's settings between runs: what the menu last booted, kept in `settings.toml`
//! in the user's config folder (`~/.config/accucast` on Linux; the `directories` crate's
//! choice on macOS and Windows).
//!
//! Only the window reads them: the defaults its menu starts from. A boot without the window
//! (`boot`, `run`, the HIL suites) is made of its flags alone, so a run means the same on
//! every machine. A boot from the menu writes them back; one from the command line does not.
//!
//! Every field may be missing, and a missing one keeps the built-in default, so a file from
//! an older accucast, or one written by hand with a few lines, still reads. A field that does
//! not read (a core or drive accucast does not have, too many controllers) is named on
//! stderr and left at its default. A file that does not parse at all leaves every default.
//!
//! Not kept: a recording (it is for one run) and a fixed clock (it is for repeating one run
//! exactly); neither should come back by surprise.

use crate::options::{CORES, DRIVES, Options, Vmu};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

/// The file's format. A change that reads differently from what is there now raises it.
pub const VERSION: u32 = 1;

/// The file as it reads, field for field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: Option<u32>,
    pub bios: Option<PathBuf>,
    pub flash: Option<PathBuf>,
    /// Empty: no disc.
    pub disc: Option<PathBuf>,
    pub drive: Option<String>,
    pub core: Option<String>,
    pub save_flash: Option<bool>,
    pub pads: Option<usize>,
    /// `none`, `blank`, or `card` (the image in `vmu_card`).
    pub vmu: Option<String>,
    pub vmu_card: Option<PathBuf>,
    /// The Broadband Adapter is plugged in.
    pub bba: Option<bool>,
    /// The host address its network is reached at.
    pub net: Option<Ipv4Addr>,
}

/// Where the file is: `$XDG_CONFIG_HOME/accucast/settings.toml` or its host's equivalent;
/// `None` if the host has no home folder to put it in.
pub fn default_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "accucast").map(|d| d.config_dir().join("settings.toml"))
}

/// A path as the file keeps it: absolute, so it means the same from any directory accucast
/// is started in.
fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

impl Settings {
    /// What to keep of `o`.
    pub fn from_options(o: &Options) -> Self {
        let (vmu, vmu_card) = match &o.vmu {
            Vmu::None => ("none", None),
            Vmu::Blank => ("blank", None),
            Vmu::Card(p) => ("card", Some(absolute(p))),
        };
        Self {
            version: Some(VERSION),
            bios: Some(absolute(&o.bios)),
            flash: Some(absolute(&o.flash)),
            disc: Some(o.disc.as_deref().map(absolute).unwrap_or_default()),
            drive: Some(o.drive.clone()),
            core: Some(o.core.clone()),
            save_flash: Some(o.save_flash),
            pads: Some(o.pads),
            vmu: Some(vmu.into()),
            vmu_card,
            bba: Some(o.net.is_some()),
            net: o.net,
        }
    }

    /// `o` with the fields the file has; the problems with the ones that do not read.
    pub fn apply(&self, o: &mut Options) -> Vec<String> {
        let mut bad = Vec::new();
        if let Some(v) = self.version.filter(|&v| v > VERSION) {
            bad.push(format!("version {v} is newer than this accucast's ({VERSION}): reading what it can"));
        }
        if let Some(p) = &self.bios {
            o.bios = p.clone();
        }
        if let Some(p) = &self.flash {
            o.flash = p.clone();
        }
        if let Some(p) = &self.disc {
            o.disc = (!p.as_os_str().is_empty()).then(|| p.clone());
        }
        match &self.drive {
            Some(d) if DRIVES.contains(&d.as_str()) => o.drive = d.clone(),
            Some(d) => bad.push(format!("drive {d:?} is not one of {DRIVES:?}")),
            None => {}
        }
        match &self.core {
            Some(c) if CORES.contains(&c.as_str()) => o.core = c.clone(),
            Some(c) => bad.push(format!("core {c:?} is not one of {CORES:?}")),
            None => {}
        }
        if let Some(s) = self.save_flash {
            o.save_flash = s;
        }
        match self.pads {
            Some(n) if n <= 4 => o.pads = n,
            Some(n) => bad.push(format!("pads {n}: there are 4 ports")),
            None => {}
        }
        match (self.vmu.as_deref(), &self.vmu_card) {
            (None, _) => {}
            (Some("none"), _) => o.vmu = Vmu::None,
            (Some("blank"), _) => o.vmu = Vmu::Blank,
            (Some("card"), Some(p)) => o.vmu = Vmu::Card(p.clone()),
            (Some("card"), None) => bad.push("vmu \"card\" needs vmu_card, the image's path".into()),
            (Some(v), _) => bad.push(format!("vmu {v:?} is not \"none\", \"blank\" or \"card\"")),
        }
        match (self.bba, self.net) {
            (Some(false), _) => o.net = None,
            (_, Some(a)) => o.net = Some(a),
            (Some(true), None) => o.net = Some(o.net.unwrap_or(crate::options::NET)),
            (None, None) => {}
        }
        bad
    }

    /// The file at `path`; `None` if there is none.
    pub fn read(path: &Path) -> Result<Option<Self>> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let s = toml::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(s))
    }

    /// Write the file at `path`, its folder made if need be. Written beside it first and
    /// renamed over it, so a crash part way leaves the old file, never half a new one.
    pub fn write(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
        }
        let text = format!("# accucast's window settings: what its menu last booted.\n{}", toml::to_string(self)?);
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }
}

/// `defaults` with the file at `path` over it: what the window's menu starts from. Each
/// problem is a line on stderr; none stops the window.
pub fn load(path: Option<&Path>, mut defaults: Options) -> Options {
    let Some(path) = path else { return defaults };
    match Settings::read(path) {
        Ok(Some(s)) => {
            for b in s.apply(&mut defaults) {
                eprintln!("settings: {}: {b}", path.display());
            }
            eprintln!("settings: {}", path.display());
        }
        Ok(None) => {}
        Err(e) => eprintln!("settings: {e:#}; using the defaults"),
    }
    defaults
}

/// Keep `o` at `path` for the next run; a failure is a line on stderr.
pub fn save(path: Option<&Path>, o: &Options) {
    if let Some(path) = path
        && let Err(e) = Settings::from_options(o).write(path)
    {
        eprintln!("settings: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        let mut o = Options::no_disc("ref");
        o.bios = "/d/bios/dc_boot.bin".into();
        o.flash = "/d/bios/dc_flash.bin".into();
        o
    }

    #[test]
    fn round_trip() {
        let mut o = options();
        o.disc = Some("/d/games/jgr.gdi".into());
        o.core = "block".into();
        o.drive = DRIVES[1].into();
        o.pads = 2;
        o.save_flash = true;
        o.vmu = Vmu::Card("/d/vmu.bin".into());
        o.net = Some(Ipv4Addr::new(10, 0, 0, 5));
        let text = toml::to_string(&Settings::from_options(&o)).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        let mut got = options();
        assert!(back.apply(&mut got).is_empty());
        assert_eq!(got, o);
    }

    #[test]
    fn not_kept() {
        let mut o = options();
        o.clock = Some(1_000_000_000);
        o.video = Some(crate::options::Video { path: "/d/out.mp4".into(), border: false, size: (640, 480), mode: Default::default(), audio: None });
        let mut got = options();
        Settings::from_options(&o).apply(&mut got);
        assert_eq!((got.clock, got.video), (None, None));
    }

    #[test]
    fn no_disc_and_no_bba() {
        let mut o = options();
        o.disc = Some("/d/a.cdi".into());
        let s: Settings = toml::from_str("disc = \"\"\nbba = false\nnet = \"10.0.0.1\"").unwrap();
        assert!(s.apply(&mut o).is_empty());
        assert_eq!((o.disc, o.net), (None, None));
    }

    #[test]
    fn missing_fields_keep_defaults() {
        let s: Settings = toml::from_str("core = \"block\"").unwrap();
        let mut o = options();
        assert!(s.apply(&mut o).is_empty());
        let mut want = options();
        want.core = "block".into();
        assert_eq!(o, want);
    }

    #[test]
    fn bad_fields_are_named_and_skipped() {
        let s: Settings = toml::from_str("core = \"turbo\"\ndrive = \"x\"\npads = 9\nvmu = \"card\"\nversion = 99\nunknown = 1").unwrap();
        let mut o = options();
        let bad = s.apply(&mut o);
        assert_eq!(bad.len(), 5, "{bad:?}");
        assert_eq!(o, options());
    }

    #[test]
    fn written_and_read() {
        let dir = std::env::temp_dir().join(format!("accucast-settings-{}", std::process::id()));
        let path = dir.join("sub/settings.toml");
        let s = Settings::from_options(&options());
        s.write(&path).unwrap();
        assert_eq!(Settings::read(&path).unwrap(), Some(s));
        assert!(!path.with_extension("toml.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(Settings::read(&path).unwrap(), None);
    }
}
