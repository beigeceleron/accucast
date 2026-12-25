//! The menu's state and decisions, apart from drawing it ([`super::ui`] draws it with Dear
//! ImGui): when it shows, where a key goes, the settings form, and what the window is asked
//! to do ([`Action`]).
//!
//! - The menu bar shows when the window opens. Escape hides and shows it while a console
//!   runs; with none running it stays up (there is nothing else to do).
//! - Keys go to the pad unless a text field has the keyboard. Escape, P (pause) and F11
//!   (fullscreen), F5 (quick save) and F8 (quick load) are the window's own.
//! - The settings form holds what the console boots with next, as typed; it becomes
//!   [`Options`] only when it reads as such, and the console boots again with them only when
//!   asked to.

use super::assign::Inputs;
use super::bind::{Capture, Maps};
use crate::encoders::{AudioCodec, Codec, Quality};
use crate::options::{self, CORES, DRIVES, Direct, Options, VIDEO_MODES, Video, VideoMode, Vmu};
use std::path::PathBuf;

/// SDL's scancodes (USB HID usages) for the window's own keys.
pub const ESCAPE: u32 = 41;
pub const P: u32 = 19;
pub const F11: u32 = 68;
pub const F5: u32 = 62;
pub const F8: u32 = 65;

/// What a key pressed does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Show or hide the menu.
    Menu,
    Pause,
    Fullscreen,
    QuickSave,
    QuickLoad,
    /// It belongs to the text field being typed in.
    Text,
    /// It goes to the pad (if it is one of the pad's keys).
    Pad,
}

/// Where a key pressed goes, while a text field has the keyboard (`typing`) or not.
pub fn route(scancode: u32, typing: bool) -> Key {
    match scancode {
        _ if typing => Key::Text,
        ESCAPE => Key::Menu,
        P => Key::Pause,
        F11 => Key::Fullscreen,
        F5 => Key::QuickSave,
        F8 => Key::QuickLoad,
        _ => Key::Pad,
    }
}

/// A file the settings name, which a file dialog can fill in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Disc,
    /// The program started in place of the disc's; the same, and the console booted with it
    /// at once.
    Program,
    OpenProgram,
    /// The folder that is the program's `/pc`.
    PcRoot,
    /// A disc as a directory (`disc.txt` and its tracks).
    DiscFolder,
    Bios,
    Flash,
    /// The card of the VMU in this port's controller (0: A).
    Vmu(u8),
    /// The recording (a file to write).
    Video,
    /// A save state to write from the running console, or to load into it. Not a
    /// setting: the answer goes to the console, not the form.
    SaveState,
    LoadState,
    /// The card of the running console's VMU in this port's controller: written to a
    /// 128 KB image, or replaced by one.
    VmuSave(u8),
    VmuLoad(u8),
    /// A script to write from the controllers' input
    /// (`crate::recording::record_input_to`): from the running console as it is now, or
    /// from power-on, the console booted again.
    InputRecord,
    InputRecordRestart,
    /// An input recording to play: the console booted as its header says
    /// (`crate::recording::replay_of`).
    InputPlay,
}

/// A window of its own beside the picture's (`side.rs`), shown and closed from the View
/// menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The tools (`tools.rs`): the program's text output, the host's performance.
    Tools,
    /// The screen of the VMU in the first slot of this port's controller (`vmu.rs`; 0: A).
    Vmu(u8),
}

impl Side {
    /// The side windows the View menu lists: the tools, and a VMU window for each port
    /// with a VMU in the console that runs (`running`), and for any still `open` from a
    /// console that had one there (to close it by).
    pub fn listed(running: Option<&Options>, open: &[Side]) -> Vec<Side> {
        let vmu = |port: usize| running.is_some_and(|o| *o.ports[port].plugged_vmu() != Vmu::None) || open.contains(&Side::Vmu(port as u8));
        std::iter::once(Side::Tools).chain((0..options::PORTS).filter(|&p| vmu(p)).map(|p| Side::Vmu(p as u8))).collect()
    }

    /// Its line in the View menu.
    pub fn label(self) -> String {
        match self {
            Side::Tools => tr!("view.tools_window").to_string(),
            Side::Vmu(port) => tr!("view.vmu_window", port = options::letter(port.min(3) as usize)),
        }
    }

    /// Its window's title and first size, in points.
    pub fn window(self) -> (String, (u32, u32)) {
        match self {
            Side::Tools => (tr!("window.tools").to_string(), (900, 640)),
            Side::Vmu(port) => (tr!("window.vmu", port = options::letter(port.min(3) as usize)), (432, 356)),
        }
    }
}

/// What the menu asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Show the side window, or close it if it shows.
    Side(Side),
    /// Boot the console (again) with these.
    Boot(Options),
    Pause(bool),
    Fullscreen(bool),
    /// Save the running console's state to its quick slot, or load it from there.
    QuickSave,
    QuickLoad,
    /// End the input recording under way.
    StopRecording,
    /// The window's size: the 640x480 picture at this scale.
    Scale(f32),
    /// What drives the controllers from now on (the Controllers window's choices).
    Input(Inputs),
    /// The mappings from now on (the Mapping window's changes).
    Maps(Maps),
    /// Ask for a file with a dialog.
    Browse(Target),
    /// Show a web page in the desktop's browser (the About window's links).
    OpenPage(&'static str),
    Quit,
}

/// The menu's state.
pub struct Menu {
    /// The menu bar (and any of its windows) is drawn.
    pub shown: bool,
    /// The settings window is open.
    pub settings: bool,
    /// The key and gamepad mapping's window is open.
    pub mapping: bool,
    /// The mapping it shows: the keyboard's (`None`) or a model of gamepad's, by its GUID.
    pub map_source: Option<String>,
    /// The control it waits for a key or a gamepad's input for.
    pub capture: Option<Capture>,
    /// What its last binding did besides (took an input from another control).
    pub map_note: Option<String>,
    /// The Controllers window is open.
    pub controllers: bool,
    /// What its last choice moved (a gamepad from another port), said in it.
    pub moved: Option<String>,
    /// The About window is open.
    pub about: bool,
    pub form: Form,
    /// The last thing to tell the user (a boot that failed, a file dialog missing).
    pub message: Option<String>,
    /// What the last save or load of a state did, shown in the menu bar.
    pub note: Option<String>,
}

impl Menu {
    /// The menu as the window opens: shown, with the settings for `options` (the console's,
    /// or with none running the defaults, the settings window open to pick a disc).
    pub fn new(options: &Options, running: bool) -> Self {
        Self { shown: true, settings: !running, mapping: false, map_source: None, capture: None, map_note: None, controllers: false, moved: None, about: false, form: Form::from(options), message: None, note: None }
    }

    /// Escape: hide the menu, or show it; with no console running it stays.
    pub fn toggle(&mut self, running: bool) {
        self.shown = !self.shown || !running;
    }

    /// The run has ended or failed: the menu comes back; if it failed, with the settings
    /// open saying why.
    pub fn ended(&mut self, why: Option<String>) {
        self.shown = true;
        if why.is_some() {
            self.settings = true;
            self.message = why;
        }
    }
}

/// The settings as the form's fields hold them.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    /// Empty: no disc.
    pub disc: String,
    /// The program started in place of the disc's. Empty: none.
    pub program: String,
    /// Its `/pc`. Empty: the folder it is in.
    pub pc_root: String,
    /// It finds dcload.
    pub dcload: bool,
    pub bios: String,
    pub flash: String,
    /// Index into [`DRIVES`] and [`CORES`].
    pub drive: usize,
    pub core: usize,
    /// A fixed clock reading at power-on (else the host's), in Unix seconds.
    pub fixed_clock: bool,
    pub clock: String,
    /// Write the flash back to its file when the run ends, if the console changed it.
    pub save_flash: bool,
    /// What is plugged into each port (the Controllers window's fields).
    pub ports: [PortForm; options::PORTS],
    pub bba: bool,
    pub net: String,
    pub record: bool,
    pub video: String,
    pub border: bool,
    pub size: String,
    /// Index into [`VIDEO_MODES`].
    pub video_mode: usize,
    /// A direct recording's encoder: [`AUTO`] or an encoder's label (`h264_vaapi:/dev/...`).
    pub encoder: String,
    /// The codec [`AUTO`] looks for, by [`Codec::ALL`]; the quality, by [`Quality::ALL`].
    pub codec: usize,
    pub quality: usize,
    /// A direct recording scaled up this many times (1-4).
    pub scale: i32,
    /// 0, the mode's own; else [`AudioCodec::ALL`]`[sound - 1]`.
    pub sound: usize,
}

/// A controller port as the form's fields hold it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PortForm {
    /// A controller is plugged in.
    pub pad: bool,
    /// The VMU in its first slot, by [`VMUS`]: 0 none, 1 a blank card, 2 the card in
    /// `vmu_path`.
    pub vmu: usize,
    pub vmu_path: String,
}

/// The encoder that is the first that works for the codec asked for.
pub const AUTO: &str = "auto";

/// The form's VMU choices, by [`Form::vmu`].
pub const VMUS: [fn() -> &'static str; 3] = [|| tr!("controllers.vmu_none"), || tr!("controllers.vmu_blank"), || tr!("controllers.vmu_card")];

impl From<&Options> for Form {
    fn from(o: &Options) -> Self {
        let text = |p: &PathBuf| p.display().to_string();
        let video = o.video.as_ref();
        let direct = match video.map(|v| &v.mode) {
            Some(VideoMode::Direct(d)) => Some(d),
            _ => None,
        };
        Self {
            disc: o.disc.as_ref().map(text).unwrap_or_default(),
            program: o.program.as_ref().map(|p| text(&p.elf)).unwrap_or_default(),
            pc_root: o.program.as_ref().and_then(|p| p.pc_root.as_ref()).map(text).unwrap_or_default(),
            dcload: o.program.as_ref().is_none_or(|p| p.dcload),
            bios: text(&o.bios),
            flash: text(&o.flash),
            drive: DRIVES.iter().position(|&d| d == o.drive).unwrap_or(0),
            core: CORES.iter().position(|&c| c == o.core).unwrap_or(0),
            fixed_clock: o.clock.is_some(),
            clock: o.clock.map(|c| c.to_string()).unwrap_or_default(),
            save_flash: o.save_flash,
            ports: o.ports.each_ref().map(|p| PortForm {
                pad: p.pad,
                vmu: match p.vmu {
                    Vmu::None => 0,
                    Vmu::Blank => 1,
                    Vmu::Card(_) => 2,
                },
                vmu_path: match &p.vmu {
                    Vmu::Card(p) => text(p),
                    _ => String::new(),
                },
            }),
            bba: o.net.is_some(),
            net: o.net.unwrap_or(options::NET).to_string(),
            record: video.is_some(),
            video: video.map(|v| text(&v.path)).unwrap_or_default(),
            border: video.is_some_and(|v| v.border),
            size: video.map(|v| format!("{}x{}", v.size.0, v.size.1)).unwrap_or_default(),
            video_mode: match video.map(|v| &v.mode) {
                None | Some(VideoMode::Standard) => 0,
                Some(VideoMode::Lossless) => 1,
                Some(VideoMode::Direct(_)) => 2,
            },
            encoder: direct.and_then(|d| d.encoder.clone()).unwrap_or_else(|| AUTO.into()),
            codec: direct.and_then(|d| d.codec).and_then(|c| Codec::ALL.iter().position(|&x| x == c)).unwrap_or(0),
            quality: Quality::ALL.iter().position(|&q| q == direct.map(|d| d.quality).unwrap_or_default()).unwrap_or(1),
            scale: direct.map(|d| d.scale as i32).unwrap_or(1),
            sound: video.and_then(|v| v.audio).and_then(|a| AudioCodec::ALL.iter().position(|&x| x == a)).map(|i| i + 1).unwrap_or(0),
        }
    }
}

impl Form {
    /// The options the fields say, or what is wrong with them.
    pub fn options(&self) -> Result<Options, String> {
        let path = |s: &str| PathBuf::from(s.trim());
        let needed = |s: &str, what: &str| if s.trim().is_empty() { Err(tr!("form.no_file", what = what)) } else { Ok(path(s)) };
        let clock = match self.fixed_clock {
            false => None,
            true => Some(self.clock.trim().parse::<u64>().map_err(|_| tr!("form.clock", value = format_args!("{:?}", self.clock)))?),
        };
        let mut ports: [options::Port; options::PORTS] = Default::default();
        for (i, (p, to)) in self.ports.iter().zip(&mut ports).enumerate() {
            to.pad = p.pad;
            to.vmu = match p.vmu {
                0 => Vmu::None,
                1 => Vmu::Blank,
                // (Only a card that would be plugged in needs its file.)
                _ if !p.pad && p.vmu_path.trim().is_empty() => Vmu::None,
                _ => Vmu::Card(needed(&p.vmu_path, &tr!("form.vmu_card", port = options::letter(i)))?),
            };
        }
        let net = match self.bba {
            false => None,
            true => Some(self.net.trim().parse().map_err(|_| tr!("form.network", value = format_args!("{:?}", self.net)))?),
        };
        let video = match self.record {
            false => None,
            true => {
                let size = if self.size.trim().is_empty() { None } else { Some(self.size.as_str()) };
                let size = options::parse_size(size, self.border).map_err(|e| tr!("form.size", error = format_args!("{e:#}")))?;
                let mode = match VIDEO_MODES.get(self.video_mode).copied() {
                    Some("lossless") => VideoMode::Lossless,
                    Some("direct") => {
                        let auto = self.encoder.trim().is_empty() || self.encoder == AUTO;
                        VideoMode::Direct(Direct {
                            encoder: (!auto).then(|| self.encoder.clone()),
                            // A named encoder makes its own codec.
                            codec: auto.then(|| Codec::ALL[self.codec.min(Codec::ALL.len() - 1)]),
                            quality: Quality::ALL[self.quality.min(Quality::ALL.len() - 1)],
                            scale: self.scale.clamp(1, 4) as u32,
                        })
                    }
                    _ => VideoMode::Standard,
                };
                let audio = self.sound.checked_sub(1).and_then(|i| AudioCodec::ALL.get(i).copied());
                Some(Video { path: needed(&self.video, tr!("changes.recording"))?, border: self.border, size, mode, audio })
            }
        };
        Ok(Options {
            bios: needed(&self.bios, tr!("changes.bios"))?,
            flash: needed(&self.flash, tr!("changes.flash"))?,
            disc: (!self.disc.trim().is_empty()).then(|| path(&self.disc)),
            program: (!self.program.trim().is_empty()).then(|| options::Program {
                elf: path(&self.program),
                pc_root: (!self.pc_root.trim().is_empty()).then(|| path(&self.pc_root)),
                dcload: self.dcload,
            }),
            drive: DRIVES[self.drive.min(DRIVES.len() - 1)].into(),
            core: CORES[self.core.min(CORES.len() - 1)].into(),
            clock,
            save_flash: self.save_flash,
            ports,
            net,
            video,
            replay: None,
        })
    }

    /// A file dropped on the window, into its field, to be booted: a program, or a disc
    /// (then with no program). False if it is neither.
    pub fn dropped(&mut self, path: PathBuf) -> bool {
        use std::io::Read;
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut magic = [0u8; 4];
        let elf = ext == "elf" || std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && magic == *b"\x7fELF";
        if elf {
            self.chosen(Target::Program, path);
        } else if ext == "gdi" || ext == "cdi" {
            self.chosen(Target::Disc, path);
            self.program.clear();
        } else {
            return false;
        }
        true
    }

    /// A file chosen in a dialog, into its field.
    pub fn chosen(&mut self, target: Target, path: PathBuf) {
        let text = path.display().to_string();
        match target {
            Target::Disc | Target::DiscFolder => self.disc = text,
            // (Another program's folder is not this one's.)
            Target::Program | Target::OpenProgram => {
                if self.program != text {
                    self.program = text;
                    self.pc_root.clear();
                    self.dcload = true;
                }
            }
            Target::PcRoot => self.pc_root = text,
            Target::Bios => self.bios = text,
            Target::Flash => self.flash = text,
            Target::Vmu(port) => {
                let p = &mut self.ports[(port as usize).min(options::PORTS - 1)];
                p.vmu = 2;
                p.vmu_path = text;
            }
            Target::Video => {
                self.record = true;
                self.video = text;
            }
            Target::SaveState | Target::LoadState | Target::VmuSave(_) | Target::VmuLoad(_) | Target::InputRecord | Target::InputRecordRestart | Target::InputPlay => {}
        }
    }

    /// How the form differs from what the console runs with (none running: from nothing),
    /// in words; `Err` if the form does not read as options.
    pub fn pending(&self, running: Option<&Options>) -> Result<Vec<&'static str>, String> {
        let o = self.options()?;
        Ok(running.map(|r| r.changes(&o)).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            bios: "/d/bios/dc_boot.bin".into(),
            flash: "/d/bios/dc_flash.bin".into(),
            disc: Some("/discs/Jet Grind Radio (USA).gdi".into()),
            program: None,
            drive: "katana".into(),
            core: "fast".into(),
            clock: Some(1796390000),
            save_flash: true,
            ports: {
                let mut p = options::first_ports(1, Vmu::Card("/d/vmu.bin".into()));
                p[2] = options::Port { pad: true, vmu: Vmu::Blank };
                p
            },
            net: None,
            video: Some(Video { path: "/tmp/a.mp4".into(), border: true, size: (720, 480), mode: Default::default(), audio: None }),
            replay: None,
        }
    }

    #[test]
    fn a_program_in_the_form() {
        let mut f = Form::from(&options());
        assert_eq!(f.options().unwrap().program, None);
        f.chosen(Target::OpenProgram, "/k/a.elf".into());
        f.chosen(Target::PcRoot, "/k/data".into());
        f.dcload = false;
        let program = |elf: &str, root: Option<&str>, dcload| Some(options::Program { elf: elf.into(), pc_root: root.map(Into::into), dcload });
        let o = f.options().unwrap();
        // The disc stays in the drive, for the program to read.
        assert_eq!((&o.program, &o.disc), (&program("/k/a.elf", Some("/k/data"), false), &options().disc));
        assert_eq!(Form::from(&o), f);
        assert_eq!(f.pending(Some(&options())).unwrap(), [tr!("changes.program")]);
        // The same again keeps its folder; another starts afresh.
        assert!(f.dropped("/k/a.elf".into()));
        assert_eq!(f.options().unwrap().program, o.program);
        assert!(f.dropped("/k/b.ELF".into()));
        assert_eq!(f.options().unwrap().program, program("/k/b.ELF", None, true));
        // A disc dropped is what boots.
        assert!(f.dropped("/d/g.cdi".into()) && !f.dropped("/d/readme.txt".into()));
        let o = f.options().unwrap();
        assert_eq!((o.program, o.disc), (None, Some("/d/g.cdi".into())));
    }

    #[test]
    fn keys_go_where_they_belong() {
        assert_eq!(route(ESCAPE, false), Key::Menu);
        assert_eq!(route(P, false), Key::Pause);
        assert_eq!(route(F11, false), Key::Fullscreen);
        assert_eq!(route(29, false), Key::Pad);
        // Typing: everything is the text field's, Escape (which leaves it) and P included.
        for k in [ESCAPE, P, F11, 29, 40] {
            assert_eq!(route(k, true), Key::Text);
        }
    }

    /// The View menu has a VMU window for each VMU plugged in, and for one left open.
    #[test]
    fn a_vmu_window_for_each_vmu() {
        let mut o = Options::no_disc("ref");
        assert_eq!(Side::listed(None, &[]), [Side::Tools]);
        assert_eq!(Side::listed(Some(&o), &[]), [Side::Tools]);
        o.ports[2] = options::Port { pad: true, vmu: Vmu::Blank };
        o.ports[3] = options::Port { pad: false, vmu: Vmu::Blank };
        o.ports[0].vmu = Vmu::Card("/d/a.vmu".into());
        assert_eq!(Side::listed(Some(&o), &[Side::Tools]), [Side::Tools, Side::Vmu(0), Side::Vmu(2)]);
        assert_eq!(Side::listed(Some(&o), &[Side::Vmu(1)]), [Side::Tools, Side::Vmu(0), Side::Vmu(1), Side::Vmu(2)]);
        assert_eq!(Side::listed(None, &[Side::Vmu(3)]), [Side::Tools, Side::Vmu(3)]);
        assert_eq!((Side::Vmu(2).label(), Side::Vmu(2).window().0), (tr!("view.vmu_window", port = 'C'), tr!("window.vmu", port = 'C')));
    }

    #[test]
    fn the_menu_shows_and_hides() {
        let mut m = Menu::new(&options(), true);
        assert!(m.shown && !m.settings);
        m.toggle(true);
        assert!(!m.shown);
        m.toggle(true);
        assert!(m.shown);
        // Nothing running: it stays up.
        m.toggle(false);
        assert!(m.shown);
        m.toggle(true);
        m.ended(None);
        assert!(m.shown && !m.settings);
        m.toggle(true);
        m.ended(Some("bad disc".into()));
        assert!(m.shown && m.settings);
        assert_eq!(m.message.as_deref(), Some("bad disc"));
        // Nothing booted at the start: the settings are open to pick a disc.
        assert!(Menu::new(&Options::no_disc("ref"), false).settings);
    }

    /// The form shows the options it was made from and reads back as them exactly.
    #[test]
    fn the_form_round_trips() {
        let o = options();
        let f = Form::from(&o);
        assert_eq!(f.disc, "/discs/Jet Grind Radio (USA).gdi");
        assert_eq!((f.drive, f.core), (1, 2));
        assert_eq!(f.ports.clone().map(|p| (p.pad, p.vmu)), [(true, 2), (false, 0), (true, 1), (false, 0)]);
        assert_eq!(f.ports[0].vmu_path, "/d/vmu.bin");
        assert_eq!((f.clock.as_str(), f.size.as_str()), ("1796390000", "720x480"));
        assert_eq!(f.options().unwrap(), o);
        let d = Options::no_disc("block");
        let f = Form::from(&d);
        assert_eq!(f.disc, "");
        assert_eq!(f.options().unwrap(), d);
        assert_eq!(f.pending(Some(&d)).unwrap(), Vec::<&str>::new());
        assert_eq!(f.pending(None).unwrap(), Vec::<&str>::new());
    }

    /// A direct recording, by an encoder named or by codec, reads back as itself.
    #[test]
    fn direct_recordings_round_trip() {
        for (encoder, codec) in [(Some("hevc_vaapi:/dev/dri/renderD129"), None), (None, Some(Codec::Av1))] {
            let mut o = options();
            let v = o.video.as_mut().unwrap();
            v.mode = VideoMode::Direct(Direct { encoder: encoder.map(Into::into), codec, quality: Quality::High, scale: 3 });
            v.audio = Some(AudioCodec::Opus);
            let f = Form::from(&o);
            assert_eq!((f.video_mode, f.scale, f.sound), (2, 3, 2));
            assert_eq!(f.options().unwrap(), o);
        }
        let mut o = options();
        o.video.as_mut().unwrap().mode = VideoMode::Lossless;
        assert_eq!(Form::from(&o).options().unwrap(), o);
    }

    #[test]
    fn the_form_says_what_is_wrong() {
        let mut f = Form::from(&options());
        f.clock = "soon".into();
        assert_eq!(f.options().unwrap_err(), tr!("form.clock", value = "\"soon\""));
        f.fixed_clock = false;
        assert_eq!(f.options().unwrap().clock, None);
        f.bba = true;
        f.net = "localhost".into();
        assert_eq!(f.options().unwrap_err(), tr!("form.network", value = "\"localhost\""));
        f.net = " 127.0.0.3 ".into();
        assert_eq!(f.options().unwrap().net, Some("127.0.0.3".parse().unwrap()));
        f.size = "641x480".into();
        let wrong = options::parse_size(Some("641x480"), f.border).unwrap_err();
        assert_eq!(f.options().unwrap_err(), tr!("form.size", error = format_args!("{wrong:#}")));
        f.size = String::new();
        assert_eq!(f.options().unwrap().video.unwrap().size, (720, 480));
        f.bios = " ".into();
        assert_eq!(f.options().unwrap_err(), tr!("form.no_file", what = tr!("changes.bios")));
    }

    #[test]
    fn dialogs_fill_the_fields_and_changes_are_listed() {
        let o = options();
        let mut f = Form::from(&o);
        f.chosen(Target::Disc, "/discs/240pSuite.cdi".into());
        f.core = 0;
        assert_eq!(f.pending(Some(&o)).unwrap(), [tr!("changes.disc"), tr!("changes.core")]);
        f.ports[0].vmu = 0;
        f.chosen(Target::Vmu(0), "/d/other.bin".into());
        assert_eq!(f.options().unwrap().ports[0].vmu, Vmu::Card("/d/other.bin".into()));
        // Each port's card goes to its own field, and a card needs its file only where
        // there is a controller for it.
        f.chosen(Target::Vmu(3), "/d/d.bin".into());
        assert_eq!(f.options().unwrap().ports[3], options::Port { pad: false, vmu: Vmu::Card("/d/d.bin".into()) });
        f.ports[1].vmu = 2;
        assert_eq!(f.options().unwrap().ports[1].vmu, Vmu::None);
        f.ports[1].pad = true;
        assert_eq!(f.options().unwrap_err(), tr!("form.no_file", what = tr!("form.vmu_card", port = 'B')));
        f.ports[1].vmu = 1;
        assert_eq!(f.options().unwrap().ports[1], options::Port { pad: true, vmu: Vmu::Blank });
        f.record = false;
        f.chosen(Target::Video, "/tmp/b.mkv".into());
        assert_eq!(f.options().unwrap().video.unwrap().path, PathBuf::from("/tmp/b.mkv"));
        f.chosen(Target::DiscFolder, "/d/bios/dcload-ip-cd".into());
        assert_eq!(f.options().unwrap().disc, Some("/d/bios/dcload-ip-cd".into()));
    }
}
