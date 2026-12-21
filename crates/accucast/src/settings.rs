//! The window's settings between runs: what the menu last booted, kept in `settings.toml`
//! in the user's config folder (`~/.config/accucast` on Linux; the `directories` crate's
//! choice on macOS and Windows).
//!
//! Besides those, what the window's controllers are driven by ([`Host`]: the keyboard's
//! port, each port's gamepad), which no boot depends on: kept as soon as it is changed.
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

use crate::options::{CORES, DRIVES, Options, PORTS, Vmu, letter};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

/// The file's format. A change that reads differently from what is there now raises it.
pub const VERSION: u32 = 2;

/// The file as it reads, field for field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: Option<u32>,
    pub bios: Option<PathBuf>,
    pub flash: Option<PathBuf>,
    /// Empty: no disc.
    pub disc: Option<PathBuf>,
    /// The program started in place of the disc's. Empty: none.
    pub program: Option<PathBuf>,
    /// Its `/pc`. Empty: the folder it is in.
    pub pc_root: Option<PathBuf>,
    /// It finds dcload (its console and `/pc`).
    pub dcload: Option<bool>,
    pub drive: Option<String>,
    pub core: Option<String>,
    pub save_flash: Option<bool>,
    /// Version 1's controllers, in the first so many ports, and its VMU, in A1: read when
    /// there is no `[[port]]`, never written.
    #[serde(skip_serializing)]
    pub pads: Option<usize>,
    #[serde(skip_serializing)]
    pub vmu: Option<String>,
    #[serde(skip_serializing)]
    pub vmu_card: Option<PathBuf>,
    /// The Broadband Adapter is plugged in.
    pub bba: Option<bool>,
    /// The host address its network is reached at.
    pub net: Option<Ipv4Addr>,
    /// A gamepad drives its controller while another program has the focus.
    pub gamepad_in_background: Option<bool>,
    /// The controller ports, A first: one `[[port]]` each (tables go last in the file).
    pub port: Option<Vec<PortSettings>>,
    /// The keyboard's mapping: `[keyboard]`, a key's name for each control's
    /// (`a = "Z"`; `""`, no key). The window's: `gui/bind.rs`.
    pub keyboard: Option<BTreeMap<String, String>>,
    /// Each model of gamepad's mapping, by SDL's GUID: `[gamepad.<GUID>]`.
    pub gamepad: Option<BTreeMap<String, GamepadSettings>>,
}

/// One `[gamepad.<GUID>]`: a model of gamepad's mapping.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GamepadSettings {
    /// What the gamepad calls itself: for the file's reader.
    pub name: Option<String>,
    /// How far from centre (of 32768) its stick reads as centred.
    pub dead_zone: Option<i32>,
    /// A button or axis for each control's name (`a = "button:south"`; `""`, none).
    #[serde(flatten)]
    pub controls: BTreeMap<String, String>,
}

/// What drives a port's controller in the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPort {
    pub keyboard: bool,
    /// `auto` (whichever gamepad is free), `none`, or a gamepad's name for the file
    /// (the window's: `gui/assign.rs`).
    pub gamepad: String,
    /// What a named gamepad calls itself, to show while it is not plugged in.
    pub gamepad_name: String,
}

/// What drives the controllers in the window: not the console's settings (a boot is the
/// same whichever does), the host's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub ports: [HostPort; PORTS],
    pub gamepad_in_background: bool,
    /// The mappings, as the file has them ([`Settings::keyboard`], [`Settings::gamepad`]).
    pub keyboard: BTreeMap<String, String>,
    pub gamepads: BTreeMap<String, GamepadSettings>,
}

impl Default for Host {
    /// The keyboard on port A; each port's gamepad whichever is free; gamepads working
    /// while another program has the focus.
    fn default() -> Self {
        Self { ports: std::array::from_fn(|i| HostPort { keyboard: i == 0, gamepad: "auto".into(), gamepad_name: String::new() }), gamepad_in_background: true, keyboard: BTreeMap::new(), gamepads: BTreeMap::new() }
    }
}

/// One `[[port]]`: what is plugged into a controller port.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortSettings {
    pub controller: Option<bool>,
    /// The VMU in the controller's first slot: `none`, `blank`, or `card` (the image in
    /// `vmu_card`).
    pub vmu: Option<String>,
    pub vmu_card: Option<PathBuf>,
    /// The keyboard drives this port's controller (one port's at most).
    pub keyboard: Option<bool>,
    /// The gamepad that does ([`HostPort::gamepad`]), and its name.
    pub gamepad: Option<String>,
    pub gamepad_name: Option<String>,
}

/// A VMU as the file's two fields.
fn vmu_fields(v: &Vmu) -> (Option<String>, Option<PathBuf>) {
    match v {
        Vmu::None => (Some("none".into()), None),
        Vmu::Blank => (Some("blank".into()), None),
        Vmu::Card(p) => (Some("card".into()), Some(absolute(p))),
    }
}

/// The file's two fields as a VMU into `to`, or what is wrong with them (`what` names
/// them).
fn read_vmu(vmu: Option<&str>, card: &Option<PathBuf>, what: &str, to: &mut Vmu, bad: &mut Vec<String>) {
    match (vmu, card) {
        (None, _) => {}
        (Some("none"), _) => *to = Vmu::None,
        (Some("blank"), _) => *to = Vmu::Blank,
        (Some("card"), Some(p)) => *to = Vmu::Card(p.clone()),
        (Some("card"), None) => bad.push(format!("{what} \"card\" needs vmu_card, the image's path")),
        (Some(v), _) => bad.push(format!("{what} {v:?} is not \"none\", \"blank\" or \"card\"")),
    }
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
        Self {
            version: Some(VERSION),
            bios: Some(absolute(&o.bios)),
            flash: Some(absolute(&o.flash)),
            disc: Some(o.disc.as_deref().map(absolute).unwrap_or_default()),
            program: Some(o.program.as_ref().map(|p| absolute(&p.elf)).unwrap_or_default()),
            pc_root: o.program.as_ref().map(|p| p.pc_root.as_deref().map(absolute).unwrap_or_default()),
            dcload: o.program.as_ref().map(|p| p.dcload),
            drive: Some(o.drive.clone()),
            core: Some(o.core.clone()),
            save_flash: Some(o.save_flash),
            pads: None,
            vmu: None,
            vmu_card: None,
            bba: Some(o.net.is_some()),
            net: o.net,
            gamepad_in_background: None,
            keyboard: None,
            gamepad: None,
            port: Some(
                o.ports
                    .iter()
                    .map(|p| {
                        let (vmu, vmu_card) = vmu_fields(&p.vmu);
                        PortSettings { controller: Some(p.pad), vmu, vmu_card, ..Default::default() }
                    })
                    .collect(),
            ),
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
        if let Some(p) = &self.program {
            let given = |p: &PathBuf| !p.as_os_str().is_empty();
            o.program = given(p).then(|| crate::options::Program {
                elf: p.clone(),
                pc_root: self.pc_root.clone().filter(given),
                dcload: self.dcload.unwrap_or(true),
            });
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
        match &self.port {
            Some(ports) => {
                if ports.len() > PORTS {
                    bad.push(format!("{} [[port]]s: there are {PORTS} ports; reading the first {PORTS}", ports.len()));
                }
                for (i, (p, to)) in ports.iter().zip(&mut o.ports).enumerate() {
                    if let Some(c) = p.controller {
                        to.pad = c;
                    }
                    read_vmu(p.vmu.as_deref(), &p.vmu_card, &format!("port {}: vmu", letter(i)), &mut to.vmu, &mut bad);
                }
            }
            // A version 1 file.
            None => {
                match self.pads {
                    Some(n) if n <= PORTS => o.ports.iter_mut().enumerate().for_each(|(i, p)| p.pad = i < n),
                    Some(n) => bad.push(format!("pads {n}: there are {PORTS} ports")),
                    None => {}
                }
                read_vmu(self.vmu.as_deref(), &self.vmu_card, "vmu", &mut o.ports[0].vmu, &mut bad);
            }
        }
        match (self.bba, self.net) {
            (Some(false), _) => o.net = None,
            (_, Some(a)) => o.net = Some(a),
            (Some(true), None) => o.net = Some(o.net.unwrap_or(crate::options::NET)),
            (None, None) => {}
        }
        bad
    }

    /// What drives the controllers, with the defaults for what the file does not say; the
    /// keyboard on the first port that claims it.
    pub fn host(&self) -> Host {
        let mut h = Host::default();
        if let Some(b) = self.gamepad_in_background {
            h.gamepad_in_background = b;
        }
        h.keyboard = self.keyboard.clone().unwrap_or_default();
        h.gamepads = self.gamepad.clone().unwrap_or_default();
        let ports = self.port.as_deref().unwrap_or_default();
        // The keyboard is where the file puts it, once it says anything about it.
        if ports.iter().any(|p| p.keyboard.is_some()) {
            let at = ports.iter().take(PORTS).position(|p| p.keyboard == Some(true));
            h.ports.iter_mut().enumerate().for_each(|(i, p)| p.keyboard = Some(i) == at);
        }
        for (p, to) in ports.iter().zip(&mut h.ports) {
            if let Some(g) = &p.gamepad {
                to.gamepad = g.clone();
                to.gamepad_name = p.gamepad_name.clone().unwrap_or_default();
            }
        }
        h
    }

    /// Keep `h` in the file's fields, the rest as it is.
    pub fn set_host(&mut self, h: &Host) {
        self.gamepad_in_background = Some(h.gamepad_in_background);
        self.keyboard = (!h.keyboard.is_empty()).then(|| h.keyboard.clone());
        self.gamepad = (!h.gamepads.is_empty()).then(|| h.gamepads.clone());
        let ports = self.port.get_or_insert_default();
        ports.resize_with(ports.len().max(PORTS), Default::default);
        for (p, from) in ports.iter_mut().zip(&h.ports) {
            p.keyboard = Some(from.keyboard);
            p.gamepad = Some(from.gamepad.clone());
            p.gamepad_name = (!from.gamepad_name.is_empty()).then(|| from.gamepad_name.clone());
        }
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
                say!("settings: {}: {b}", path.display());
            }
            say!("settings: {}", path.display());
        }
        Ok(None) => {}
        Err(e) => say!("settings: {e:#}; using the defaults"),
    }
    defaults
}

/// The file as it is, to change part of; one that does not read is as none.
fn current(path: &Path) -> Settings {
    Settings::read(path).ok().flatten().unwrap_or_default()
}

/// Keep `o` at `path` for the next run, and what drives the controllers as the file has
/// it; a failure is a line on stderr.
pub fn save(path: Option<&Path>, o: &Options) {
    let Some(path) = path else { return };
    let was = current(path);
    let mut s = Settings::from_options(o);
    if was.gamepad_in_background.is_some() || was.keyboard.is_some() || was.gamepad.is_some() || was.port.iter().flatten().any(|p| p.keyboard.is_some() || p.gamepad.is_some()) {
        s.set_host(&was.host());
    }
    if let Err(e) = s.write(path) {
        say!("settings: {e:#}");
    }
}

/// What drives the controllers, from the file at `path`.
pub fn load_host(path: Option<&Path>) -> Host {
    path.map(|p| current(p).host()).unwrap_or_default()
}

/// Keep `h` at `path`, the rest of the file as it is; a failure is a line on stderr.
pub fn save_host(path: Option<&Path>, h: &Host) {
    let Some(path) = path else { return };
    let mut s = current(path);
    s.version = Some(VERSION);
    s.set_host(h);
    if let Err(e) = s.write(path) {
        say!("settings: {e:#}");
    }
}

/// The settings file for the window: where it keeps what it boots and what drives the
/// controllers (`None`: nowhere, `--no-settings`).
#[derive(Clone, Debug)]
pub struct Store(pub Option<PathBuf>);

impl Store {
    pub fn save(&self, o: &Options) {
        save(self.0.as_deref(), o)
    }
    pub fn host(&self) -> Host {
        load_host(self.0.as_deref())
    }
    pub fn save_host(&self, h: &Host) {
        save_host(self.0.as_deref(), h)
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
        o.ports[2].pad = true;
        o.ports[3].vmu = Vmu::Blank;
        o.save_flash = true;
        o.ports[0].vmu = Vmu::Card("/d/vmu.bin".into());
        o.ports[2].vmu = Vmu::Card("/d/c.bin".into());
        o.net = Some(Ipv4Addr::new(10, 0, 0, 5));
        let text = toml::to_string(&Settings::from_options(&o)).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        let mut got = options();
        assert!(back.apply(&mut got).is_empty());
        assert_eq!(got, o);
        // A program, with and without a /pc of its own; then none again.
        for program in [
            Some(crate::options::Program { elf: "/d/a.elf".into(), pc_root: None, dcload: true }),
            Some(crate::options::Program { elf: "/d/a.elf".into(), pc_root: Some("/d/assets".into()), dcload: false }),
            None,
        ] {
            o.program = program;
            let text = toml::to_string(&Settings::from_options(&o)).unwrap();
            toml::from_str::<Settings>(&text).unwrap().apply(&mut got);
            assert_eq!(got, o);
        }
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

    /// A file from before the ports had tables of their own.
    #[test]
    fn a_version_1_file_reads() {
        let s: Settings = toml::from_str("version = 1\npads = 3\nvmu = \"card\"\nvmu_card = \"/d/v.bin\"").unwrap();
        let mut o = options();
        o.ports[3].pad = true;
        assert!(s.apply(&mut o).is_empty());
        assert_eq!(o.ports, crate::options::first_ports(3, Vmu::Card("/d/v.bin".into())));
        // Written back, it is the ports' tables alone.
        let text = toml::to_string(&Settings::from_options(&o)).unwrap();
        assert!(!text.contains("pads") && text.contains("[[port]]") && text.contains("version = 2"), "{text}");
        // With both, the tables are what counts.
        let s: Settings = toml::from_str("pads = 4\nvmu = \"blank\"\n[[port]]\n[[port]]\ncontroller = true").unwrap();
        let mut o = options();
        assert!(s.apply(&mut o).is_empty());
        assert_eq!(o.ports, crate::options::first_ports(2, Vmu::None));
    }

    #[test]
    fn bad_ports_are_named_and_skipped() {
        let s: Settings = toml::from_str("[[port]]\nvmu = \"card\"\n[[port]]\nvmu = \"x\"\ncontroller = true\n[[port]]\n[[port]]\n[[port]]\ncontroller = true").unwrap();
        let mut o = options();
        let bad = s.apply(&mut o);
        assert_eq!(bad.len(), 3, "{bad:?}");
        assert!(bad[1].starts_with("port A: vmu") && bad[2].starts_with("port B: vmu"), "{bad:?}");
        assert_eq!(o.ports, crate::options::first_ports(2, Vmu::None));
    }

    /// What drives the controllers is kept beside what is booted, each leaving the other.
    #[test]
    fn the_hosts_side_is_kept_apart() {
        let dir = std::env::temp_dir().join(format!("accucast-host-{}", std::process::id()));
        let path = dir.join("settings.toml");
        let store = Store(Some(path.clone()));
        // No file: the defaults.
        let d = Host::default();
        assert_eq!(store.host(), d);
        assert_eq!((d.ports.clone().map(|p| p.keyboard), d.ports[2].gamepad.as_str(), d.gamepad_in_background), ([true, false, false, false], "auto", true));
        let mut o = options();
        o.ports[1] = crate::options::Port { pad: true, vmu: Vmu::Blank };
        store.save(&o);
        // A file that says nothing of it: still the defaults, and a boot adds nothing.
        assert_eq!(store.host(), d);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("keyboard"));
        let mut h = d.clone();
        h.ports[0].keyboard = false;
        h.ports[2].keyboard = true;
        h.ports[1] = HostPort { keyboard: false, gamepad: "0300#1".into(), gamepad_name: "A Pad".into() };
        h.ports[3].gamepad = "none".into();
        h.gamepad_in_background = false;
        h.keyboard.insert("a".into(), "Space".into());
        h.gamepads.insert("0300abcd".into(), GamepadSettings { name: Some("A Pad".into()), dead_zone: Some(5000), controls: [("a".to_string(), "button:east".to_string()), ("x".to_string(), String::new())].into() });
        store.save_host(&h);
        assert_eq!(store.host(), h);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[keyboard]\na = \"Space\"") && text.contains("[gamepad.0300abcd]") && text.contains("dead_zone = 5000") && text.contains("a = \"button:east\""), "{text}");
        // What is booted is as it was, and a boot leaves the host's side.
        let mut got = options();
        assert!(Settings::read(&path).unwrap().unwrap().apply(&mut got).is_empty());
        assert_eq!(got, o);
        o.ports[1].pad = false;
        o.core = "block".into();
        store.save(&o);
        assert_eq!(store.host(), h);
        let mut got = options();
        Settings::read(&path).unwrap().unwrap().apply(&mut got);
        assert_eq!(got, o);
        // Nowhere to keep it: nothing is written, the defaults are read.
        let none = Store(None);
        none.save_host(&h);
        none.save(&o);
        assert_eq!(none.host(), d);
        std::fs::remove_dir_all(&dir).unwrap();
        // Before any boot: the host's side alone makes the file.
        store.save_host(&h);
        assert_eq!(store.host(), h);
        let mut got = options();
        assert!(Settings::read(&path).unwrap().unwrap().apply(&mut got).is_empty());
        assert_eq!(got, options());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The keyboard drives one port: the first the file gives it to; none if it says so.
    #[test]
    fn the_keyboard_has_one_port() {
        let s: Settings = toml::from_str("[[port]]\n[[port]]\nkeyboard = true\n[[port]]\nkeyboard = true\ngamepad = \"none\"").unwrap();
        let h = s.host();
        assert_eq!(h.ports.clone().map(|p| p.keyboard), [false, true, false, false]);
        assert_eq!(h.ports.map(|p| p.gamepad), ["auto", "auto", "none", "auto"]);
        let s: Settings = toml::from_str("[[port]]\nkeyboard = false").unwrap();
        assert_eq!(s.host().ports.map(|p| p.keyboard), [false; 4]);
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
