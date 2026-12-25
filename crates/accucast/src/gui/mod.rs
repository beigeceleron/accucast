//! The window: the console's picture as it runs, the keyboard and a gamepad as its
//! controller, and a menu over the picture.
//!
//! Three threads:
//! - the main thread pumps SDL's events (macOS requires it there): keys ([`keys`]) and the
//!   gamepad ([`gamepad`]) go to the pad, mouse and keys to the menu while it shows
//!   ([`ui`]), resizes to the present thread; the menu's actions boot, pause or stop the
//!   console ([`session`]) or change the window;
//! - the emulation thread makes and runs the machine in real time ([`crate::live`]), each
//!   field into a triple buffer ([`crate::present`]); booting again from the menu ends it
//!   and starts another;
//! - the present thread shows the newest field ([`vulkan`]) on its own Vulkan device,
//!   never the renderer's, and the menu's triangles over it while it shows.
//!
//! Other windows can be open beside this one ([`side`]: the tools, from the View
//! menu), each with a present thread and a Dear ImGui context of its own; closing the main
//! window ends them all.
//!
//! The menu ([`menu`]) shows when the window opens; Escape hides and shows it while a
//! console runs. It never reaches the machine but through [`crate::live::Command`]s (pause,
//! resume, quit), so what the console computes is the same with it open or not. Keys besides
//! the pad's: P pauses and resumes, F11 is fullscreen. The title shows the speed the host
//! could run at (`live::Throttle::host_speed`), the menu's status line that and the share of
//! real time kept.
//!
//! Each port with a controller has a gamepad of its own, given out by [`assign`]: the
//! gamepads SDL knows go to the ports in order, A first, at the start or when plugged in
//! (port A's can be picked in the menu); when one is unplugged, its port takes the next
//! one free if there is another. What it held is let go when it goes. The keyboard drives
//! port A's controller beside its gamepad. A gamepad drives its controller whichever program has the focus
//! (SDL's `SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS`), unless the Controller menu says not to:
//! then what it held is let go when the focus goes to another program. The keyboard is the
//! controller's while any of accucast's windows has the focus (a side window's keys go to
//! the pad too); the host gives no window another program's keys.
//!
//! `ACCUCAST_FRAME_LOG=DIR` writes, for checking the window against the scan, every
//! field the scan produced (`scanned.txt`, [`crate::present::scan_log`]; any `boot` writes
//! it, and each boot from the menu starts it again), every field the present thread
//! uploaded (`presented.txt`, the same), and the last one uploaded (`last.ppm`).

mod assign;
mod bind;
mod gamepad;
mod icon;
mod keys;
mod menu;
mod output;
mod performance;
mod registers;
mod session;
mod side;
mod sound;
mod tools;
mod ui;
mod vmu;
mod vulkan;

use crate::live::Live;
use crate::options::Options;
use accucast_core::machine::Machine;
use accucast_pvr::system::System;
use anyhow::Result;

/// The emulation thread's work for each boot: make the machine with the options and run it
/// with the [`Live`] given.
pub trait Start: Fn(&Options, Live<Machine<System>>) -> Result<()> + Send + Sync + 'static {}
impl<F: Fn(&Options, Live<Machine<System>>) -> Result<()> + Send + Sync + 'static> Start for F {}

pub use window::{Screen, run};

mod window {
    use super::assign::{self, Inputs, PadId, Want};
    use super::bind::{self, Maps, RawPad};
    use super::gamepad;
    use accucast_core::maple::controller::PadState;
    use crate::options::{PORTS, letter};
    use super::menu::{self, Action, Key, Menu, Target};
    use super::session::{Session, State};
    use super::side::SideWindow;
    use super::ui::{Overlay, Ui, View};
    use super::{Start, keys::Keys, vulkan};
    use crate::options::Options;
    use crate::present;
    use accucast_core::machine::Machine;
    use accucast_core::maple::controller::Pad;
    use accucast_pvr::system::System;
    use anyhow::{Context, Result, anyhow};
    use sdl3::event::{Event, WindowEvent};
    use sdl3::joystick::JoystickId;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Sender, channel};
    use std::time::{Duration, Instant};

    /// SDL's hint: gamepad events arrive while another program has the focus.
    const BACKGROUND_HINT: &str = "SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS";

    /// The window's first size: the 640x480 picture at 1.5x.
    const SIZE: (u32, u32) = (960, 720);

    /// A gamepad plugged in. Each is open, so that what it holds is known: for the
    /// controller it drives, and for the Mapping window, which binds what is pressed on it.
    struct Open {
        id: JoystickId,
        pad: sdl3::gamepad::Gamepad,
        /// SDL's GUID for its model, as text, and what it calls itself.
        guid: String,
        name: String,
        raw: RawPad,
    }

    /// The gamepads plugged in (in SDL's order) and which of them drives each port.
    struct Pads {
        sdl: Option<sdl3::GamepadSubsystem>,
        open: Vec<Open>,
        port: [Option<JoystickId>; PORTS],
        /// The gamepad each port wants ([`assign`]).
        want: [Want; PORTS],
        /// The ports with a controller in the console that runs.
        active: [bool; PORTS],
    }

    impl Pads {
        /// The gamepads plugged in, by SDL's id and as the settings name them.
        fn plugged(&self) -> Vec<(JoystickId, PadId)> {
            assign::named(&self.open.iter().map(|o| (o.id, o.guid.clone())).collect::<Vec<_>>())
        }

        fn get(&self, id: JoystickId) -> Option<&Open> {
            self.open.iter().find(|o| o.id == id)
        }

        fn get_mut(&mut self, id: JoystickId) -> Option<&mut Open> {
            self.open.iter_mut().find(|o| o.id == id)
        }

        /// Open the gamepads that have been plugged in, let go of those that have gone,
        /// and give them to the ports as [`assign`] says.
        fn update(&mut self) {
            let Some(sdl) = self.sdl.clone() else { return };
            let mut open = Vec::new();
            for id in sdl.gamepads().unwrap_or_default() {
                match self.open.iter().position(|o| o.id == id) {
                    Some(i) => open.push(self.open.swap_remove(i)),
                    None => match sdl.open(id) {
                        Ok(pad) => open.push(Open { id, guid: sdl.guid_for_id(id).string(), name: pad.name().unwrap_or_else(|| tr!("controllers.unnamed", id = id)), raw: gamepad::read(&pad), pad }),
                        Err(e) => say!("window: opening gamepad {id}: {e}"),
                    },
                }
            }
            self.open = open;
            let port = assign::assign(&self.want, self.active, &self.plugged(), self.port);
            for (p, (new, old)) in port.iter().zip(&self.port).enumerate().filter(|(_, (new, old))| new != old) {
                match new.and_then(|id| self.get(id)) {
                    Some(o) => say!("window: gamepad {} drives port {}", o.name, letter(p)),
                    None if old.is_some() => say!("window: no gamepad drives port {} now", letter(p)),
                    None => {}
                }
            }
            self.port = port;
        }

        /// Read everything the gamepads hold now (the window got the focus back).
        fn sync_all(&mut self) {
            self.open.iter_mut().for_each(|o| o.raw = gamepad::read(&o.pad));
        }

        /// Everything let go (the window lost the focus, and gamepads are not to work
        /// from behind).
        fn release_all(&mut self) {
            self.open.iter_mut().for_each(|o| o.raw = RawPad::default());
        }

        /// What `port`'s gamepad makes of its controller, by its model's mapping.
        fn state(&self, port: usize, maps: &Maps) -> PadState {
            self.port[port].and_then(|id| self.get(id)).map_or(PadState::default(), |o| maps.pad(&o.guid).state(&o.raw))
        }

        /// The ports with a controller have changed (a boot).
        fn ports(&mut self, active: [bool; PORTS]) -> bool {
            let changed = self.active != active;
            if changed {
                self.active = active;
                self.update();
            }
            changed
        }

        /// The gamepads plugged in, as the settings name them and by what they call
        /// themselves, for the menu.
        fn list(&self) -> Vec<(PadId, String)> {
            self.plugged().into_iter().zip(&self.open).map(|((_, pad), o)| (pad, o.name.clone())).collect()
        }

        /// The gamepad driving each port, as the settings name them.
        fn driving(&self) -> [Option<PadId>; PORTS] {
            let plugged = self.plugged();
            self.port.map(|id| id.and_then(|id| plugged.iter().find(|(x, _)| *x == id).map(|(_, pad)| pad.clone())))
        }
    }

    /// Ask for a file for `target` with SDL's dialog (the desktop's file chooser, through
    /// its portal or zenity); the answer comes on `answers`.
    fn browse(window: &sdl3::video::Window, target: Target, current: &str, answers: &Sender<Result<(Target, PathBuf), String>>) {
        use sdl3::dialog::{DialogError, DialogFileFilter, show_open_file_dialog, show_open_folder_dialog, show_save_file_dialog};
        let tx = answers.clone();
        let answer = Box::new(move |r: Result<Vec<PathBuf>, DialogError>, _: Option<DialogFileFilter>| {
            let _ = match r {
                Ok(mut paths) if !paths.is_empty() => tx.send(Ok((target, paths.remove(0)))),
                Ok(_) | Err(DialogError::Canceled) => Ok(()),
                Err(e) => tx.send(Err(tr!("dialog.none_type", error = e))),
            };
        });
        // Start where the field points, if that is somewhere.
        let at = std::path::Path::new(current.trim());
        let at = if at.is_dir() { Some(at.to_path_buf()) } else { at.parent().filter(|p| p.is_dir()).map(|p| p.to_path_buf()) };
        let filters: Vec<DialogFileFilter> = match target {
            Target::Disc => vec![DialogFileFilter { name: tr!("dialog.discs"), pattern: "gdi;cdi" }, DialogFileFilter { name: tr!("dialog.all"), pattern: "*" }],
            Target::Program | Target::OpenProgram => vec![DialogFileFilter { name: tr!("dialog.programs"), pattern: "elf" }, DialogFileFilter { name: tr!("dialog.all"), pattern: "*" }],
            Target::Bios | Target::Flash | Target::Vmu(_) | Target::VmuSave(_) | Target::VmuLoad(_) => vec![DialogFileFilter { name: tr!("dialog.images"), pattern: "bin" }, DialogFileFilter { name: tr!("dialog.all"), pattern: "*" }],
            Target::Video => vec![DialogFileFilter { name: tr!("dialog.videos"), pattern: "mp4;mkv;mov" }],
            Target::SaveState | Target::LoadState => vec![DialogFileFilter { name: tr!("dialog.states"), pattern: "state" }, DialogFileFilter { name: tr!("dialog.all"), pattern: "*" }],
            Target::InputRecord | Target::InputRecordRestart | Target::InputPlay => vec![DialogFileFilter { name: tr!("dialog.inputs"), pattern: "input" }, DialogFileFilter { name: tr!("dialog.all"), pattern: "*" }],
            Target::DiscFolder | Target::PcRoot => vec![],
        };
        let r = match target {
            Target::DiscFolder | Target::PcRoot => Ok(show_open_folder_dialog(at, false, window, answer)),
            Target::Video | Target::SaveState | Target::VmuSave(_) | Target::InputRecord | Target::InputRecordRestart => show_save_file_dialog(&filters, at, window, answer),
            _ => show_open_file_dialog(&filters, at, false, window, answer),
        };
        if let Err(e) = r {
            let _ = answers.send(Err(tr!("dialog.none", error = e)));
        }
    }

    /// Boot the console with `o` for the menu: what is running ends, `o` is kept for the
    /// next run, and the settings close, or say why not.
    fn boot(session: &mut Session<Machine<System>>, menu: &mut Menu, store: &crate::settings::Store, recording: &Arc<AtomicBool>, o: Result<Options, String>) -> bool {
        match o.and_then(|o| session.boot(o.clone()).map(|()| o).map_err(|e| format!("{e:#}"))) {
            Ok(o) => {
                recording_of(session, recording);
                // (Playing a recording again is not a change of settings.)
                if o.replay.is_none() {
                    store.save(&o);
                }
                menu.message = None;
                menu.note = None;
                menu.settings = false;
                true
            }
            Err(e) => {
                menu.message = Some(e);
                menu.settings = true;
                menu.shown = true;
                false
            }
        }
    }

    /// The quick slot's file for a run: one per program or disc (by its file's name), in the data
    /// folder's `states`.
    fn quick_slot(o: &Options) -> Option<PathBuf> {
        let name = o.program.as_ref().map(|p| &p.elf).or(o.disc.as_ref()).and_then(|d| d.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "no-disc".into());
        let dir = directories::ProjectDirs::from("", "", "accucast")?.data_dir().join("states");
        Some(dir.join(format!("{name}.state")))
    }

    /// Write the running console's state to `path` on the emulation thread; what happened
    /// comes back on `notes`.
    fn save_state(session: &Session<Machine<System>>, path: PathBuf, notes: &Sender<String>) {
        let tx = notes.clone();
        session.with(move |m| {
            let r = path.parent().filter(|d| !d.as_os_str().is_empty()).map_or(Ok(()), std::fs::create_dir_all).map_err(anyhow::Error::from).and_then(|()| crate::console::write_state(m, &path));
            let _ = tx.send(match r {
                Ok(()) => tr!("note.state_saved", path = path.display()),
                Err(e) => tr!("note.state_save_failed", error = format_args!("{e:#}")),
            });
        });
    }

    /// Put the running console in the state `path` holds, on the emulation thread. An
    /// input recording under way goes back to that state if it was saved during the
    /// recording, and ends otherwise (`recording` follows).
    fn load_state(session: &Session<Machine<System>>, path: PathBuf, notes: &Sender<String>, recording: &Arc<AtomicBool>) {
        let (tx, recording) = (notes.clone(), recording.clone());
        session.with(move |m| {
            let was = m.mem().dc.maple.record.is_some();
            let r = crate::console::read_state(m, &path);
            let now = m.mem().dc.maple.record.is_some();
            recording.store(now, Ordering::Relaxed);
            let _ = tx.send(match r {
                Ok(()) if was && now => tr!("note.state_loaded_recording", path = path.display()),
                Ok(()) if was => tr!("note.state_loaded_recording_ended", path = path.display()),
                Ok(()) => tr!("note.state_loaded", path = path.display()),
                // A state that does not fit the run is found before anything changes; one
                // whose data is bad can fail after the console's parts were moved.
                Err(e) if m.mem().dc.rom.is_empty() => tr!("note.state_load_broke", error = format_args!("{e:#}")),
                Err(e) => tr!("note.state_load_failed", error = format_args!("{e:#}")),
            });
        });
    }

    /// Start writing the running console's controller input to `path` as a script
    /// (`crate::recording::record_input_to`), on the emulation thread.
    fn record_input(session: &Session<Machine<System>>, path: PathBuf, notes: &Sender<String>, recording: &Arc<AtomicBool>) {
        let Some(o) = session.options().cloned() else { return };
        let (tx, recording) = (notes.clone(), recording.clone());
        session.with(move |m| {
            let r = crate::recording::record_input_to(m, &path, &o);
            recording.store(m.mem().dc.maple.record.is_some(), Ordering::Relaxed);
            let _ = tx.send(r.unwrap_or_else(|e| tr!("note.record_failed", error = format_args!("{e:#}"))));
        });
    }

    /// Have `recording` say whether the console just booted records its input (the
    /// command line's `--record-input` starts one with every boot).
    fn recording_of(session: &Session<Machine<System>>, recording: &Arc<AtomicBool>) {
        recording.store(false, Ordering::Relaxed);
        let recording = recording.clone();
        session.with(move |m| recording.store(m.mem().dc.maple.record.is_some(), Ordering::Relaxed));
    }

    /// End the input recording under way, on the emulation thread.
    fn stop_recording(session: &Session<Machine<System>>, notes: &Sender<String>, recording: &Arc<AtomicBool>) {
        let (tx, recording) = (notes.clone(), recording.clone());
        session.with(move |m| {
            let note = crate::recording::stop_input(m);
            recording.store(false, Ordering::Relaxed);
            let _ = tx.send(note.unwrap_or_else(|| tr!("note.not_recording").into()));
        });
    }

    /// The card of the VMU in `port`'s controller, through the device's save-state hooks.
    fn vmu_card(m: &mut Machine<System>, port: usize) -> Option<accucast_core::maple::vmu::Card> {
        card_of(m.mem().dc.maple.slots[port][0].as_deref()?)
    }

    pub(crate) fn card_of(dev: &dyn accucast_core::maple::MapleDevice) -> Option<accucast_core::maple::vmu::Card> {
        accucast_core::state::from_bytes(&dev.save()).ok()
    }

    /// Put `image`'s flash in the card of `dev`, keeping its LCD and clock.
    pub(crate) fn swap_card(dev: &mut dyn accucast_core::maple::MapleDevice, image: Vec<u8>) -> Result<()> {
        let mut c = card_of(dev).ok_or_else(|| anyhow!("the device in the slot is not a VMU"))?;
        let new = accucast_core::maple::vmu::Card::from_image(image).ok_or_else(|| anyhow!("a VMU image is 131072 bytes"))?;
        c.flash = new.flash;
        c.dirty = false;
        dev.load(&accucast_core::state::to_bytes(&c)?)?;
        Ok(())
    }

    /// Write the card of the running console's VMU in `port`'s controller to `path` as a
    /// 128 KB image.
    fn vmu_save(session: &Session<Machine<System>>, port: usize, path: PathBuf, notes: &Sender<String>) {
        let tx = notes.clone();
        session.with(move |m| {
            let at = letter(port);
            let r = match vmu_card(m, port) {
                None => Err(anyhow!("no VMU in {at}1")),
                Some(c) => std::fs::write(&path, &c.flash).map_err(anyhow::Error::from),
            };
            let _ = tx.send(match r {
                Ok(()) => tr!("note.vmu_saved", port = at, path = path.display()),
                Err(e) => tr!("note.vmu_save_failed", port = at, error = format_args!("{e:#}")),
            });
        });
    }

    /// Put the 128 KB image in `path` in the running console's VMU, as if the card were
    /// swapped: its LCD and clock stay. The run's own card file (if it has one) is written
    /// on exit only if the program changes the card after this.
    fn vmu_load(session: &Session<Machine<System>>, port: usize, path: PathBuf, notes: &Sender<String>) {
        let tx = notes.clone();
        session.with(move |m| {
            let at = letter(port);
            let r = (|| {
                let image = std::fs::read(&path)?;
                swap_card(m.mem().dc.maple.slots[port][0].as_deref_mut().ok_or_else(|| anyhow!("no VMU in {at}1"))?, image)
            })();
            let _ = tx.send(match r {
                Ok(()) => tr!("note.vmu_loaded", port = at, path = path.display()),
                Err(e) => tr!("note.vmu_load_failed", port = at, error = format_args!("{e:#}")),
            });
        });
    }

    /// The running console's quick slot.
    fn menu_quick(session: &Session<Machine<System>>) -> Option<PathBuf> {
        session.options().and_then(quick_slot)
    }

    /// Quick save (`save`) or load, if a console runs and there is a slot.
    fn quick(session: &Session<Machine<System>>, slot: &Option<PathBuf>, save: bool, notes: &Sender<String>, recording: &Arc<AtomicBool>) {
        let Some(p) = slot.clone().filter(|_| session.state().running()) else { return };
        if save {
            save_state(session, p, notes);
        } else if p.exists() {
            load_state(session, p, notes, recording);
        } else {
            let _ = notes.send(tr!("note.no_quick_save", path = p.display()));
        }
    }

    /// The window, open on the host's display, with the Vulkan surface its picture goes to.
    pub struct Screen {
        sdl: sdl3::Sdl,
        video: sdl3::VideoSubsystem,
        window: sdl3::video::Window,
        vk: Arc<vulkan::Instance>,
        surface: ash::vk::SurfaceKHR,
    }

    impl Screen {
        /// Open the window. An error means there is nowhere to show one: no display (a
        /// console login, a server, a job with no desktop), or one a Vulkan picture cannot
        /// go to. The program then runs without the window, so this must be all that can
        /// fail for want of a display.
        pub fn open() -> Result<Screen> {
            // The desktop knows the windows as the program its menu lists by this name.
            let _ = sdl3::set_app_metadata(Some("accucast"), None, Some(super::icon::APP_ID));
            let sdl = sdl3::init().map_err(|e| anyhow!("starting SDL: {e}"))?;
            let video = sdl.video().map_err(|e| anyhow!("{e}"))?;
            let mut window = video
                .window(tr!("title.idle"), SIZE.0, SIZE.1)
                .vulkan()
                .resizable()
                .high_pixel_density()
                .position_centered()
                .build()
                .context("opening the window")?;
            super::icon::set(&mut window);
            let extensions = window.vulkan_instance_extensions().map_err(|e| anyhow!("Vulkan surface extensions: {e}"))?;
            let vk = Arc::new(vulkan::Instance::new(&extensions)?);
            let surface = unsafe { window.vulkan_create_surface(vk.instance.handle()) }.map_err(|e| anyhow!("making the window's Vulkan surface: {e}"))?;
            Ok(Screen { sdl, video, window, vk, surface })
        }
    }

    /// Show the window's menu on `screen`; boot `first` (the command line's options) at once, or
    /// with none wait for the menu to boot something (from `defaults`). Each boot runs on
    /// the emulation thread in real time with `start`. Shown until the window is closed or
    /// the menu quits; a run that ends leaves its last picture up. A boot from the command
    /// line that fails closes the window with its error, as before the menu; one from the
    /// menu says why in the menu. A boot from the menu that starts is given to `keep`
    /// (the settings file, for the next run).
    pub fn run(screen: Screen, first: Option<Options>, defaults: Options, store: crate::settings::Store, start: impl Start) -> Result<()> {
        let Screen { sdl, video, mut window, vk, surface } = screen;
        say!("window: SDL {} on {}", sdl3::version::version(), video.current_video_driver());

        let log = std::env::var_os("ACCUCAST_FRAME_LOG").map(PathBuf::from);
        if let Some(dir) = &log {
            std::fs::create_dir_all(dir)?;
        }
        let (publisher, latest) = present::frames();
        let waker = latest.waker();
        let shared = Arc::new(vulkan::Shared::default());
        shared.set_size(window.size_in_pixels());
        let presenter = {
            let (vk, shared, log) = (vk.clone(), shared.clone(), log.clone());
            std::thread::Builder::new().name("present".into()).spawn(move || {
                let r = vulkan::present(&vk, surface, latest, &shared, log.as_deref());
                if let Err(e) = &r {
                    say!("window: {e:#}");
                }
                r
            })?
        };

        let port_pads: [Pad; PORTS] = Default::default();
        let mut session = Session::new(Arc::new(start), port_pads.clone(), publisher, waker.clone());
        // The sound, as it is made (none, with a note, if the host has no output).
        let speaker = super::sound::Speaker::open(&sdl).map_err(|e| say!("window: no sound: {e:#}")).ok();
        session.sound = speaker.as_ref().map(|s| s.queue.clone());
        let mut menu = Menu::new(first.as_ref().unwrap_or(&defaults), first.is_some());
        // The hardware encoders that work, for the menu's recordings: from the cache, or
        // found in the background (a second or two) the first time.
        let encoders: Arc<std::sync::OnceLock<Result<Vec<String>, String>>> = Default::default();
        {
            let encoders = encoders.clone();
            std::thread::Builder::new().name("encoders".into()).spawn(move || {
                let found = crate::encoders::cached().map(|p| p.working().map(|e| e.label()).collect()).map_err(|e| format!("{e:#}"));
                let _ = encoders.set(found);
            })?;
        }
        // A failure of the command line's boot closes the window, as it did before the menu.
        let mut from_cli = first.is_some();
        if let Some(o) = first {
            session.boot(o)?;
        }
        let (mut ui, atlas) = Ui::new(Some(video.clipboard()));
        let _ = shared.atlas.set(atlas);
        let text = video.text_input();
        let (answers, dialogs) = channel();
        let (notes_tx, notes) = channel::<String>();
        // An input recording is under way (the emulation thread says).
        let recording = Arc::new(AtomicBool::new(false));
        // Where the last one went: the next dialog starts there.
        let mut recorded = String::new();
        recording_of(&session, &recording);

        let mut events = sdl.event_pump().map_err(|e| anyhow!("SDL's events: {e}"))?;
        let mut keys = Keys::default();
        // What drives the controllers and by which mappings: as the settings file has
        // them, and kept there as they change.
        let host = store.host();
        let mut inputs = Inputs::from_host(&host);
        let (mut maps, bad) = Maps::from_host(&host, super::keys::from_name);
        for b in bad {
            say!("settings: {b}");
        }
        let keep = |inputs: &Inputs, maps: &Maps| {
            let mut h = inputs.host();
            maps.fill(&mut h, super::keys::name);
            store.save_host(&h);
        };
        // An axis the Mapping window has just bound, until it comes back to rest: it is
        // not taken again for the next control while it is still held over.
        let mut axis_held: Option<(JoystickId, u8)> = None;
        sdl3::hint::set(BACKGROUND_HINT, if inputs.background { "1" } else { "0" });
        // (Until a console runs, port A's controller is the one to drive.)
        let mut pads = Pads { sdl: sdl.gamepad().map_err(|e| say!("window: no gamepads: {e}")).ok(), open: Vec::new(), port: [None; PORTS], want: inputs.want.clone(), active: [true, false, false, false] };
        pads.update();
        // The keyboard drives one port's controller, beside that port's gamepad.
        let input = |keys: &Keys, pads: &Pads, keyboard: Option<usize>, maps: &Maps| {
            for (port, pad) in port_pads.iter().enumerate() {
                let keys = if keyboard == Some(port) { keys.state(&maps.keyboard) } else { Default::default() };
                pad.set(gamepad::combine(keys, pads.state(port, maps)));
            }
        };
        input(&keys, &pads, inputs.keyboard, &maps);
        let mut result = Ok(());
        let mut title = String::new();
        let mut titled = Instant::now();
        // The menu's triangles last given to the present thread (None: hidden).
        let mut shown: Option<Arc<Overlay>> = None;
        // The windows open beside this one.
        let mut sides: Vec<SideWindow> = Vec::new();
        'events: loop {
            let first = events.wait_event_timeout(Duration::from_millis(if menu.shown { 50 } else { 100 }));
            // Input the menu should see at once (it is drawn twice after it, so that what
            // the input opened is laid out).
            let mut touched = false;
            for e in first.into_iter().chain(std::iter::from_fn(|| events.poll_event())) {
                // A side window's own events: its input and size, or its closing. Its keys
                // go on to the controller as this window's do, and the focus coming and
                // going is handled for both alike.
                let side = e.get_window_id().and_then(|id| sides.iter().position(|s| s.id() == id));
                if let Some(i) = side {
                    if matches!(e, Event::Window { win_event: WindowEvent::CloseRequested, .. }) {
                        sides.remove(i);
                        touched = true;
                        continue;
                    }
                    sides[i].event(&e);
                    if !matches!(e, Event::KeyDown { .. } | Event::KeyUp { .. } | Event::Window { win_event: WindowEvent::FocusLost | WindowEvent::FocusGained, .. }) {
                        continue;
                    }
                }
                // A text field has the keyboard, in the window the event is for.
                let typing = match side {
                    Some(i) => sides[i].typing(),
                    None => menu.shown && ui.typing(),
                };
                if menu.shown && side.is_none() {
                    ui.event(&e);
                    touched |= matches!(e, Event::MouseMotion { .. } | Event::MouseButtonDown { .. } | Event::MouseButtonUp { .. } | Event::MouseWheel { .. } | Event::TextInput { .. } | Event::KeyDown { .. } | Event::KeyUp { .. });
                }
                // The Mapping window is waiting for a key or a gamepad's input to bind: the
                // next one of its source's is it. Escape gives up; a key of the window's
                // own is not to be had.
                if let Some(cap) = menu.capture.filter(|_| menu.mapping) {
                    let key = matches!(e, Event::KeyDown { repeat: false, .. });
                    let seen = match &e {
                        Event::KeyDown { scancode: Some(sc), repeat: false, .. } => {
                            let key = *sc as u32;
                            if key == menu::ESCAPE {
                                menu.capture = None;
                                None
                            } else if menu.map_source.is_none() && menu::route(key, false) != Key::Pad {
                                menu.map_note = Some(tr!("mapping.own_key", key = super::keys::name(key)));
                                None
                            } else {
                                Some(bind::Seen::Key(key))
                            }
                        }
                        Event::GamepadButtonDown { which, button, .. } => pads.get(*which).map(|o| bind::Seen::Button { guid: &o.guid, name: &o.name, button: *button as i32 as u8 }),
                        // (An axis just bound is not taken again until it is back at rest.)
                        Event::GamepadAxisMotion { which, axis, value, .. } if axis_held == Some((*which, *axis as i32 as u8)) => {
                            if (*value as i32).abs() < bind::AXIS_AT_REST {
                                axis_held = None;
                            }
                            None
                        }
                        Event::GamepadAxisMotion { which, axis, value, .. } => pads.get(*which).map(|o| bind::Seen::Axis { guid: &o.guid, name: &o.name, axis: *axis as i32 as u8, value: *value as i32 }),
                        _ => None,
                    };
                    if let Some(from) = seen.and_then(|seen| maps.take(&menu.map_source, cap.control, seen)) {
                        if let Event::GamepadAxisMotion { which, axis, .. } = &e {
                            axis_held = Some((*which, *axis as i32 as u8));
                        }
                        menu.map_note = from.map(|f| tr!("mapping.taken", control = f.label()));
                        menu.capture = cap.after();
                        keep(&inputs, &maps);
                        input(&keys, &pads, inputs.keyboard, &maps);
                    }
                    // (A key pressed while it waits is the window's: not the pad's, nor
                    // the menu's.)
                    if key {
                        touched = true;
                        continue;
                    }
                }
                match e {
                    Event::Quit { .. } | Event::Window { win_event: WindowEvent::CloseRequested, .. } => break 'events,
                    Event::Window { win_event: WindowEvent::PixelSizeChanged(w, h), .. } => {
                        shared.set_size((w.max(0) as u32, h.max(0) as u32));
                        waker.wake();
                        touched = true;
                    }
                    // A program or a disc dropped on the window is booted.
                    Event::DropFile { filename, .. } => {
                        if menu.form.dropped(PathBuf::from(&filename)) {
                            let o = menu.form.options();
                            from_cli &= !boot(&mut session, &mut menu, &store, &recording, o);
                        } else {
                            menu.shown = true;
                            menu.note = Some(tr!("note.not_to_open", file = std::path::Path::new(&filename).file_name().unwrap_or_default().to_string_lossy()));
                        }
                        touched = true;
                    }
                    Event::Window { win_event: WindowEvent::Exposed, .. } => {
                        shared.redraw.store(true, Ordering::Relaxed);
                        waker.wake();
                    }
                    // The keys held are let go (their release will go elsewhere); the
                    // gamepad's too, if it is not to drive the controller from behind.
                    Event::Window { win_event: WindowEvent::FocusLost, .. } => {
                        keys.release_all();
                        if !inputs.background {
                            pads.release_all();
                        }
                        input(&keys, &pads, inputs.keyboard, &maps);
                    }
                    Event::Window { win_event: WindowEvent::FocusGained, .. } => {
                        pads.sync_all();
                        input(&keys, &pads, inputs.keyboard, &maps);
                    }
                    Event::GamepadAdded { .. } => {
                        pads.update();
                        input(&keys, &pads, inputs.keyboard, &maps);
                    }
                    Event::GamepadRemoved { .. } => {
                        pads.update();
                        input(&keys, &pads, inputs.keyboard, &maps);
                    }
                    Event::GamepadRemapped { which, .. } => {
                        if let Some(o) = pads.get_mut(which) {
                            o.raw = gamepad::read(&o.pad);
                            input(&keys, &pads, inputs.keyboard, &maps);
                        }
                    }
                    Event::GamepadButtonDown { which, button, .. } | Event::GamepadButtonUp { which, button, .. } => {
                        if let Some(o) = pads.get_mut(which) {
                            o.raw.button(button as i32 as u8, matches!(e, Event::GamepadButtonDown { .. }));
                            input(&keys, &pads, inputs.keyboard, &maps);
                        }
                    }
                    Event::GamepadAxisMotion { which, axis, value, .. } => {
                        if let Some(o) = pads.get_mut(which) {
                            o.raw.axis(axis as i32 as u8, value);
                            input(&keys, &pads, inputs.keyboard, &maps);
                        }
                    }
                    // (The menu and fullscreen are this window's: not from a side window.)
                    Event::KeyDown { scancode: Some(sc), repeat, .. } => match menu::route(sc as u32, typing) {
                        Key::Menu | Key::Fullscreen if side.is_some() => {}
                        Key::Menu if !repeat => {
                            menu.toggle(session.state().running());
                            touched = true;
                        }
                        Key::Pause if !repeat => {
                            if let State::Running { paused, .. } = session.state() {
                                session.pause(!paused);
                            }
                        }
                        Key::QuickSave if !repeat => quick(&session, &menu_quick(&session), true, &notes_tx, &recording),
                        Key::QuickLoad if !repeat => quick(&session, &menu_quick(&session), false, &notes_tx, &recording),
                        Key::Fullscreen if !repeat => {
                            let full = window.fullscreen_state() != sdl3::video::FullscreenType::Off;
                            let _ = window.set_fullscreen(!full);
                        }
                        Key::Pad if !repeat => {
                            keys.key(sc as u32, true);
                            input(&keys, &pads, inputs.keyboard, &maps);
                        }
                        _ => {}
                    },
                    // A key let go always reaches the pad (it may have been pressed before
                    // a text field took the keyboard).
                    Event::KeyUp { scancode: Some(sc), .. } => {
                        keys.key(sc as u32, false);
                        input(&keys, &pads, inputs.keyboard, &maps);
                    }
                    _ => {}
                }
            }
            while let Ok(a) = dialogs.try_recv() {
                match a {
                    Ok((Target::SaveState, path)) => save_state(&session, path, &notes_tx),
                    Ok((Target::LoadState, path)) => load_state(&session, path, &notes_tx, &recording),
                    Ok((Target::InputRecord, path)) => {
                        recorded = path.display().to_string();
                        record_input(&session, path, &notes_tx, &recording);
                    }
                    // From power-on: the console booted again as it was, the recording
                    // started before its first cycle.
                    Ok((Target::InputRecordRestart, path)) => {
                        if let Some(o) = session.options().cloned() {
                            recording.store(false, Ordering::Relaxed);
                            match session.boot(o) {
                                Ok(()) => {
                                    recorded = path.display().to_string();
                                    record_input(&session, path, &notes_tx, &recording);
                                }
                                Err(e) => menu.message = Some(format!("{e:#}")),
                            }
                        }
                    }
                    // The console booted as the recording's header says, on the core in
                    // use, and the script played; the player's input goes to it too.
                    Ok((Target::InputPlay, path)) => {
                        let core = session.options().map_or(&defaults.core, |o| &o.core).clone();
                        match crate::recording::replay_of(&path, &core).and_then(|o| session.boot(o)) {
                            Ok(()) => {
                                recording_of(&session, &recording);
                                recorded = path.display().to_string();
                                from_cli = false;
                                menu.message = None;
                                menu.settings = false;
                                let _ = notes_tx.send(tr!("note.playing", path = path.display()));
                            }
                            Err(e) => menu.message = Some(format!("{e:#}")),
                        }
                    }
                    Ok((Target::VmuSave(p), path)) => vmu_save(&session, (p as usize).min(PORTS - 1), path, &notes_tx),
                    Ok((Target::VmuLoad(p), path)) => vmu_load(&session, (p as usize).min(PORTS - 1), path, &notes_tx),
                    Ok((Target::OpenProgram, path)) => {
                        menu.form.chosen(Target::OpenProgram, path);
                        let o = menu.form.options();
                        from_cli &= !boot(&mut session, &mut menu, &store, &recording, o);
                    }
                    Ok((target, path)) => menu.form.chosen(target, path),
                    Err(e) => menu.message = Some(e),
                }
                touched = true;
            }
            while let Ok(n) = notes.try_recv() {
                say!("window: {n}");
                menu.note = Some(n);
                touched = true;
            }
            for s in session.take_said() {
                say!("window: {}", s.note);
                menu.note = Some(s.note);
                menu.message = s.message.or(menu.message.take());
                touched = true;
            }
            if let Some(r) = session.poll(false) {
                recording.store(false, Ordering::Relaxed);
                if from_cli && r.is_err() {
                    result = r;
                    break;
                }
                if let Err(e) = &r {
                    say!("window: the console stopped: {e:#}");
                }
                menu.ended(r.err().map(|e| tr!("note.stopped", error = format_args!("{e:#}"))));
                touched = true;
            }
            if presenter.is_finished() {
                break;
            }
            let state = session.state();
            // While the console is paused the tools show it exactly where it stands: its
            // registers and its VMU's screen read there each time round (a state loaded
            // meanwhile shows too).
            if !sides.is_empty() && matches!(state, State::Running { paused: true, .. }) {
                session.with(|m| {
                    crate::regs::publish(crate::regs::Registers::of(m));
                    crate::vmu::publish_all(m);
                });
            }
            sides.retain(|s| !s.failed());
            for s in &mut sides {
                s.frame();
            }
            if titled.elapsed() >= Duration::from_millis(500) {
                titled = Instant::now();
                let hint = if menu.shown { "" } else { tr!("title.hint") };
                let t = match &state {
                    State::Idle => tr!("title.idle").to_string(),
                    State::Ended | State::Failed(_) => tr!("title.ended").to_string(),
                    State::Running { paused: true, .. } => format!("{}{hint}", tr!("title.paused")),
                    State::Running { host, .. } => format!("{}{hint}", tr!("title.running", host = format_args!("{:.0}", host * 100.0))),
                };
                if t != title {
                    let _ = window.set_title(&t);
                    title = t;
                }
            }
            if !menu.shown {
                if shown.take().is_some() {
                    *shared.overlay.lock().unwrap() = None;
                    shared.redraw.store(true, Ordering::Relaxed);
                    waker.wake();
                }
                if text.is_active(&window) {
                    text.stop(&window);
                }
                continue;
            }
            // The menu: a frame of it (two after input), given to the present thread if it
            // changed, and what was asked in it done.
            let (pt, px) = (window.size(), window.size_in_pixels());
            let size = [pt.0.max(1) as f32, pt.1.max(1) as f32];
            let scale = [px.0 as f32 / size[0], px.1 as f32 / size[1]];
            // The gamepads go to the ports with a controller in the console that runs.
            if let Some(o) = session.options()
                && pads.ports(o.ports.clone().map(|p| p.pad))
            {
                input(&keys, &pads, inputs.keyboard, &maps);
            }
            let gamepads = pads.list();

            let view = View {
                state: &state,
                running: session.options(),
                gamepads: &gamepads,
                inputs: &inputs,
                maps: &maps,
                driving: pads.driving(),
                pressed: port_pads.each_ref().map(|p| p.get() != Default::default()),
                fullscreen: window.fullscreen_state() != sdl3::video::FullscreenType::Off,
                recording: recording.load(Ordering::Relaxed),
                encoders: encoders.get(),
                sides: &sides.iter().map(|s| s.side).collect::<Vec<_>>(),
            };
            let mut actions = Vec::new();
            let mut overlay = Overlay::default();
            for _ in 0..if touched { 2 } else { 1 } {
                let (o, a) = ui.frame(size, scale, &mut menu, &view);
                overlay = o;
                actions.extend(a);
            }
            if shown.as_deref() != Some(&overlay) {
                let o = Arc::new(overlay);
                shown = Some(o.clone());
                *shared.overlay.lock().unwrap() = Some(o);
                shared.redraw.store(true, Ordering::Relaxed);
                waker.wake();
            }
            match (ui.typing(), text.is_active(&window)) {
                (true, false) => text.start(&window),
                (false, true) => text.stop(&window),
                _ => {}
            }
            for a in actions {
                match a {
                    Action::Boot(o) => from_cli &= !boot(&mut session, &mut menu, &store, &recording, Ok(o)),
                    Action::Side(side) => match sides.iter().position(|s| s.side == side) {
                        Some(i) => drop(sides.remove(i)),
                        None => match SideWindow::open(&video, &vk, side) {
                            Ok(s) => sides.push(s),
                            Err(e) => menu.message = Some(format!("{e:#}")),
                        },
                    },
                    Action::Pause(p) => session.pause(p),
                    Action::QuickSave => quick(&session, &menu_quick(&session), true, &notes_tx, &recording),
                    Action::QuickLoad => quick(&session, &menu_quick(&session), false, &notes_tx, &recording),
                    Action::StopRecording => stop_recording(&session, &notes_tx, &recording),
                    Action::Fullscreen(f) => {
                        let _ = window.set_fullscreen(f);
                    }
                    Action::Scale(s) => {
                        let _ = window.set_size((640.0 * s) as u32, (480.0 * s) as u32);
                    }
                    Action::Input(i) => {
                        if i.background != inputs.background {
                            sdl3::hint::set(BACKGROUND_HINT, if i.background { "1" } else { "0" });
                        }
                        inputs = i;
                        pads.want = inputs.want.clone();
                        pads.update();
                        input(&keys, &pads, inputs.keyboard, &maps);
                        keep(&inputs, &maps);
                    }
                    Action::Maps(m) => {
                        maps = m;
                        input(&keys, &pads, inputs.keyboard, &maps);
                        keep(&inputs, &maps);
                    }
                    Action::Browse(t) => {
                        let slot = menu_quick(&session).map(|p| p.display().to_string()).unwrap_or_default();
                        let current = match t {
                            Target::Disc | Target::DiscFolder => &menu.form.disc,
                            Target::Program | Target::OpenProgram => &menu.form.program,
                            // (With none given, where the program is.)
                            Target::PcRoot if menu.form.pc_root.trim().is_empty() => &menu.form.program,
                            Target::PcRoot => &menu.form.pc_root,
                            Target::Bios => &menu.form.bios,
                            Target::Flash => &menu.form.flash,
                            Target::Vmu(p) | Target::VmuSave(p) | Target::VmuLoad(p) => &menu.form.ports[(p as usize).min(PORTS - 1)].vmu_path,
                            Target::Video => &menu.form.video,
                            Target::SaveState | Target::LoadState => &slot,
                            Target::InputRecord | Target::InputRecordRestart | Target::InputPlay if !recorded.is_empty() => &recorded,
                            Target::InputRecord | Target::InputRecordRestart | Target::InputPlay => &slot,
                        };
                        browse(&window, t, current, &answers);
                    }
                    Action::OpenPage(url) => {
                        if let Err(e) = sdl3::url::open_url(url) {
                            menu.note = Some(tr!("about.no_browser", error = e));
                        }
                    }
                    Action::Quit => break 'events,
                }
            }
        }

        if let Some(r) = session.stop()
            && result.is_ok()
        {
            result = r;
        }
        drop(sides);
        shared.stop.store(true, Ordering::Relaxed);
        waker.wake();
        let shown = presenter.join().map_err(|_| anyhow!("the present thread panicked")).and_then(|r| r);
        unsafe { vk.destroy_surface(surface) };
        drop(window);
        result.and(shown)
    }
}

#[cfg(test)]
mod vmu_tests {
    use super::window::{card_of, swap_card};
    use accucast_core::maple::vmu::{Card, Vmu};

    #[test]
    fn a_card_is_saved_and_swapped() {
        let (mut dev, handle) = Vmu::new(Card::formatted([0x20, 0x26, 0x12, 0x10, 0, 0, 0, 3]));
        handle.borrow_mut().lcd[5] = 0xAA;
        assert_eq!(card_of(&dev).unwrap().flash, handle.borrow().flash);
        let image: Vec<u8> = (0..131072u32).map(|i| (i * 7) as u8).collect();
        swap_card(&mut dev, image.clone()).unwrap();
        assert_eq!(handle.borrow().flash, image);
        assert_eq!(handle.borrow().lcd[5], 0xAA);
        assert!(swap_card(&mut dev, vec![0; 100]).is_err());
        assert_eq!(handle.borrow().flash, image);
    }
}
