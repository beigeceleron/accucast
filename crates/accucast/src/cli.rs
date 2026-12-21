//! The command line: its flags ([`Cli`]), and `boot`'s as what to boot and how to run it
//! ([`boot_flags`]). A recording's `accucast boot` line is read with the same parser
//! (`crate::recording::replay_of`), so a flag's name stays as it is once recordings carry it.

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

use crate::{encoders, settings};
use crate::options::{self, Options, PORTS, Port, Vmu, default_bios, default_disc, default_flash};

#[derive(Parser)]
#[command(name = "accucast", about = "Cycle-accurate Dreamcast emulator")]
pub(crate) struct Cli {
    /// Without one the window opens with no console running and its menu up, to pick a disc
    /// and boot it.
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
    /// Run without the window, in the terminal alone: `boot` then runs as fast as the host
    /// goes (`boot --realtime`: at the console's speed), with no keyboard or gamepad, to its
    /// `--seconds`. Without `--cli`, `accucast` and `accucast boot` open the window; where
    /// there is no display to open it on they say so and run as with `--cli`. The other
    /// subcommands, and `boot --gdb`, never open one.
    #[arg(long, global = true)]
    pub cli: bool,
    /// The CPU core: `ref`, the interpreter, one instruction at a time; `block`, blocks
    /// decoded from the instruction cache and run from cycle schedules
    /// (`accucast_core::sh4::fast`); `fast`, the same with generated code. All three agree step
    /// for step. The default is `fast` on an x86-64 or AArch64 host (the ones there is
    /// generated code for) and `ref` on any other. `run --trace` and `run --record` watch every step
    /// and so run on `ref`; `run`'s list of exceptions taken is kept only on `ref`.
    ///
    /// The window's menu starts from the core its settings file names; `--core` given
    /// overrides it.
    #[arg(long, global = true, value_parser = options::CORES)]
    core: Option<String>,
    /// The window's settings file (what its menu starts from, and where a boot from the menu
    /// is kept). The default is `settings.toml` in the user's config folder
    /// (`~/.config/accucast` on Linux). Only the window reads it: a run without the window is
    /// made of its flags alone.
    #[arg(long, global = true, conflicts_with = "no_settings")]
    settings: Option<PathBuf>,
    /// The window neither reads nor writes a settings file.
    #[arg(long, global = true)]
    no_settings: bool,
}

impl Cli {
    /// The core named, or [`options::DEFAULT_CORE`].
    pub fn core(&self) -> String {
        self.core.clone().unwrap_or_else(|| options::DEFAULT_CORE.into())
    }

    /// The window's settings file, if it has one ([`settings`]).
    pub fn settings_path(&self) -> Option<PathBuf> {
        if self.no_settings { None } else { self.settings.clone().or_else(settings::default_path) }
    }

    /// What the window's menu starts from: `boot`'s defaults with no disc, the settings file
    /// over them, and `--core` over that.
    pub fn window_defaults(&self, path: Option<&std::path::Path>) -> Options {
        let mut o = settings::load(path, Options::no_disc(&self.core()));
        if let Some(c) = &self.core {
            o.core = c.clone();
        }
        o
    }
}

#[derive(Subcommand)]
pub(crate) enum Cmd {
    /// List Vulkan devices and whether they meet the renderer baseline.
    VkProbe,
    /// Find which hardware video encoders the installed ffmpeg has that work on this host
    /// (each tried with a short encode), keep the answer for `--video-mode direct`, and list
    /// them.
    VideoProbe,
    /// Say which parts of two save states differ (two states of one run at the same step
    /// must not: for finding what a load does not bring back).
    StateDiff { a: PathBuf, b: PathBuf },
    /// Run a program built for `dc-tool -x` (a KOS ELF) as dcload-ip would start it.
    Run(RunArgs),
    /// Play an input recording made with `boot --record-input` or the window's "Record
    /// input": boot what its first lines say it was recorded on (the `accucast boot` line
    /// there) and play it, in the window, where the player's input then goes to the
    /// console too; with `--cli`, to where the recording stopped.
    Play {
        script: PathBuf,
        /// Run for this many console seconds from power-on, not to where the recording
        /// stopped (with the window: not until closed).
        #[arg(long)]
        seconds: Option<f64>,
    },
    /// Power the console on: the boot ROM runs from the reset vector.
    Boot(BootArgs),
}

/// The console both `run` and `boot` put together: its boot ROM, flash, disc and drive,
/// and what is plugged into its controller ports.
#[derive(Args)]
pub(crate) struct ConsoleArgs {
    /// The boot ROM image (2 MB): the machine does not run without one.
    #[arg(long, default_value_os_t = default_bios())]
    pub bios: PathBuf,
    /// The disc in the drive: a `.gdi` file (a GD-ROM), a DiscJuggler `.cdi` image (a CD-R,
    /// presented as a CD; `accucast_core::gdrom::cdi`), or a directory with `disc.txt` and
    /// its tracks (`accucast_core::gdrom::Disc`). The default is the dcload-ip disc,
    /// `dcload-ip-cd` beside the boot ROM; with `boot --elf`, no disc.
    #[arg(long)]
    pub disc: Option<PathBuf>,
    /// Whose timing the GD-ROM drive has (`accucast_core::gdrom::Profile`): `gdemu`, the
    /// GDemu on the HIL console, as measured; `katana`, Sega's GD-M "Real Katana Speed"
    /// model, from its firmware (CAV speed by LBA, readahead), not measured on our
    /// console; `unlimited`, the GD-M's "No Speed Restrictions"; `hw`, a physical drive's
    /// published 4x and 6x-12x through the GD-M model, with a provisional seek time from
    /// its published access time (250 ms at 1/3 stroke; not measured).
    #[arg(long, default_value = "gdemu", value_parser = accucast_core::gdrom::Profile::NAMES)]
    pub drive: String,
    /// The console's flash image (128 KB).
    #[arg(long, default_value_os_t = default_flash())]
    pub flash: PathBuf,
    /// Controllers plugged into ports A, B, ... (0-4). The HIL console usually has one, in
    /// port A, and no VMU.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(0..=4))]
    pub pads: u8,
    /// The ports with a controller, by their letters (`AC`; `""` for none), in place of
    /// `--pads`' first so many.
    #[arg(long, value_name = "LETTERS", conflicts_with = "pads", value_parser = port_letters)]
    pub ports: Option<PortSet>,
    /// A VMU in a controller's first slot with this 128 KB card image, read if it exists
    /// and written back when the program changed it: `FILE` for port A's controller (A1),
    /// `B=FILE` (C, D) for another's; once for each. (A file whose own name starts like
    /// that: `./B=FILE`.) Nothing is plugged into a port with no controller.
    #[arg(long, value_name = "[PORT=]FILE")]
    pub vmu: Vec<String>,
    /// A VMU in A1 with a freshly formatted card, thrown away afterwards (the
    /// earlier captures, such as cache_suite's, had one).
    #[arg(long)]
    pub vmu_blank: bool,
    /// The same in the first slots of these ports' controllers (`BC`).
    #[arg(long, value_name = "LETTERS", value_parser = port_letters)]
    pub vmu_blank_in: Option<PortSet>,
}

/// Ports named by their letters.
pub type PortSet = [bool; PORTS];

/// `--ports`' letters.
fn port_letters(s: &str) -> Result<PortSet, String> {
    let mut set = [false; PORTS];
    for c in s.chars() {
        set[options::port_of(c).ok_or_else(|| format!("{c:?} is no port: they are A, B, C and D"))?] = true;
    }
    Ok(set)
}

/// One `--vmu`: the port (A unless `X=` names one) and the card's file.
fn vmu_flag(s: &str) -> (usize, PathBuf) {
    let mut c = s.chars();
    match (c.next().and_then(options::port_of), c.next()) {
        (Some(port), Some('=')) => (port, s[2..].into()),
        _ => (0, s.into()),
    }
}

impl ConsoleArgs {
    /// What the flags plug into each port. A card's file wins over a blank card, as
    /// `--vmu` over `--vmu-blank` ([`Vmu::from_flags`]).
    pub fn ports(&self) -> Result<[Port; PORTS]> {
        let mut blank = self.vmu_blank_in.unwrap_or_default();
        blank[0] |= self.vmu_blank;
        let mut cards: [Option<PathBuf>; PORTS] = Default::default();
        for v in &self.vmu {
            let (port, path) = vmu_flag(v);
            anyhow::ensure!(!path.as_os_str().is_empty(), "--vmu {v}: no file named");
            anyhow::ensure!(cards[port].is_none(), "--vmu: port {} is given two cards", options::letter(port));
            cards[port] = Some(path);
        }
        let pads = self.ports.unwrap_or(std::array::from_fn(|i| i < self.pads as usize));
        Ok(std::array::from_fn(|i| Port { pad: pads[i], vmu: Vmu::from_flags(cards[i].take(), blank[i]) }))
    }
}

/// Running under the debugger.
#[derive(Args)]
pub(crate) struct GdbArgs {
    /// Serve GDB on this TCP port (127.0.0.1) before running: the interpreter runs one
    /// step at a time under it (`gdb.rs`). When GDB detaches the machine runs on. A
    /// run under the debugger has no window, as with `--cli`.
    #[arg(long)]
    pub gdb: Option<u16>,
    /// With `--gdb`: run this many steps at full speed first, then wait for GDB. With
    /// `boot --elf` they count from the program's entry, where GDB is waited for without
    /// this.
    #[arg(long, default_value_t = 0)]
    pub gdb_from: u64,
}

impl GdbArgs {
    /// GDB's port and the steps to run before waiting for it, if it is to be served.
    pub fn port(&self) -> Option<(u16, u64)> {
        self.gdb.map(|p| (p, self.gdb_from))
    }
}

/// `run`'s flags.
#[derive(Args)]
pub(crate) struct RunArgs {
    pub elf: PathBuf,
    #[command(flatten)]
    pub console: ConsoleArgs,
    /// Run the boot ROM from reset until it first looks for a disc, then start the
    /// program, which then calls the ROM's own syscalls. Without it the ROM's code does
    /// not run and its syscalls are served in Rust.
    #[arg(long)]
    pub rom_boot: bool,
    /// Host directory the program's `/pc` maps to (dc-tool maps it to `/`).
    /// Without it, opening `/pc` files fails.
    #[arg(long)]
    pub pc_root: Option<PathBuf>,
    /// For testing: stop after this many steps. Without it the program runs until it ends
    /// (or Ctrl-C).
    #[arg(long)]
    pub max_steps: Option<u64>,
    /// On stop, print the last N program counters.
    #[arg(long, default_value_t = 32)]
    pub trace: usize,
    /// On stop, say how much of the program's time its blocks decide on their own
    /// (`accucast_core::sh4::timing::BlockStats`).
    #[arg(long)]
    pub block_stats: bool,
    /// Write the PCs of instructions executed from step `--record-from` on, as runs of
    /// consecutive addresses, and the code they ran (for the core experiments); beside it
    /// `.io` (loads from outside RAM), `.r15` (R15 at each run) and `.irq` (when each
    /// interrupt taken was first pending, and the address it interrupted).
    #[arg(long)]
    pub record: Option<PathBuf>,
    #[arg(long, default_value_t = 0)]
    pub record_from: u64,
    /// On stop, write the CPU's registers and system RAM (as the CPU sees it, through
    /// the operand cache), then QACR0 and QACR1, to this file (for the core experiments).
    #[arg(long)]
    pub snapshot: Option<PathBuf>,
    #[command(flatten)]
    pub gdb: GdbArgs,
    /// Write what the console plays (the AICA's DAC, 44100 Hz stereo, from the start)
    /// to this WAV file when the run ends.
    #[arg(long)]
    pub audio: Option<PathBuf>,
    /// On stop, write system RAM (16 MB, as the CPU sees it) to this file (for a
    /// program that leaves its results in RAM for dc-tool to fetch).
    #[arg(long)]
    pub dump_ram: Option<PathBuf>,
    /// Controller input played at set console times from this script: a line per
    /// change, such as `20 press X`, `25.5 release X`, `30 tap A`, `32 B hold START`
    /// (`accucast_core::maple::script` has every form). Times count from the program's
    /// start (with `--rom-boot`, from reset).
    #[arg(long)]
    pub input: Option<PathBuf>,
}

/// `boot`'s default `--trace`, which the window's boots run with too ([`Dev::window`]).
const BOOT_TRACE: usize = 64;

/// The program `boot` starts. `-m`, `-c` and `-n` are dc-tool's own letters, so that a
/// Makefile written for it runs with `KOS_LOADER="accucast boot --elf"`.
#[derive(Args)]
pub(crate) struct ProgramArgs {
    /// Start this program (a KOS ELF): the boot ROM runs until it first looks for a disc,
    /// then the program is started as dc-tool would start it, its console output going to
    /// the terminal and its `/pc` being a folder here. The drive is empty unless `--disc` is given.
    /// With `--cli`, accucast's exit code is the program's.
    #[arg(long, value_name = "FILE")]
    elf: Option<PathBuf>,
    /// The host folder that is the program's `/pc`. The default is the folder the ELF is
    /// in; `/`, for a program that gives whole host paths (as dc-tool has it by default).
    #[arg(short = 'm', short_alias = 'c', long, value_name = "DIR", requires = "elf")]
    pc_root: Option<PathBuf>,
    /// Start the program as `dc-tool -n` does: it finds no dcload, so its output goes down
    /// the serial port and it has no `/pc`.
    #[arg(short = 'n', long, requires = "elf", conflicts_with = "pc_root")]
    no_dcload: bool,
}

impl ProgramArgs {
    fn program(self) -> Result<Option<options::Program>> {
        let ProgramArgs { elf, pc_root, no_dcload } = self;
        if let Some(d) = &pc_root {
            anyhow::ensure!(d.is_dir(), "--pc-root {}: no such folder", d.display());
        }
        Ok(elf.map(|elf| options::Program { elf, pc_root, dcload: !no_dcload }))
    }
}

/// `boot`'s flags.
#[derive(Args)]
pub(crate) struct BootArgs {
    #[command(flatten)]
    pub program: ProgramArgs,
    #[command(flatten)]
    pub console: ConsoleArgs,
    /// For testing: stop after this many steps (a run to `--seconds`, or in real time, does
    /// not count them). Without it, and without `--seconds`, the console runs until it
    /// stops by itself (or Ctrl-C).
    #[arg(long)]
    pub max_steps: Option<u64>,
    /// Stop once the console has run this long (its own time: CPU cycles at 199.5
    /// MHz), however many steps that takes; progress every 5 seconds of it.
    #[arg(long, conflicts_with = "gdb")]
    pub seconds: Option<f64>,
    /// On stop, print the last N program counters.
    #[arg(long, default_value_t = BOOT_TRACE)]
    pub trace: usize,
    /// On stop, write system RAM (16 MB, as the CPU sees it) to this file.
    #[arg(long)]
    pub dump_ram: Option<PathBuf>,
    /// On stop, write what the console played (the AICA's DAC, 44100 Hz stereo, from
    /// power-on) to this WAV file (`--video` with `--video-audio flac` puts the same samples,
    /// losslessly, in the video).
    #[arg(long)]
    pub audio: Option<PathBuf>,
    /// Controller input played at set console times from this script: a line per
    /// change, such as `20 press X`, `25.5 release X`, `30 tap A`, `32 B hold START`
    /// (`accucast_core::maple::script` has every form). Times count from power-on. A
    /// line `20.5 save boot.state` writes the console's state to a file at that time
    /// (for `--load-state`; a relative path is from the script's folder). A time can
    /// also be `@` and the SH-4 cycle itself (`@3591000000 press START`), which is exact.
    #[arg(long)]
    pub input: Option<PathBuf>,
    /// Write the controllers' input down to this file as an `--input` script, each
    /// change at the SH-4 cycle of the Maple transfer that first read it: played back
    /// with the flags its first lines give, the console gets the same input cycle for
    /// cycle. With the window or `--realtime` it is what the player did (the window's
    /// Console menu starts and stops one too); with `--input`, that script with its
    /// times made exact. Started after power-on (`--load-state`), it writes the
    /// console's state then beside it (`.state`) for the replay to start from.
    #[arg(long)]
    pub record_input: Option<PathBuf>,
    /// Start from this save state (`--save-state`, or a `save` line in `--input`)
    /// instead of power-on: the console as it was then, with this run's devices
    /// (give the flags the state's run had: the same disc, `--pads`, `--vmu`, BBA or
    /// not). `--seconds` still counts from power-on.
    #[arg(long)]
    pub load_state: Option<PathBuf>,
    /// Write the console's state to this file when the run ends (zstd-compressed;
    /// `--load-state` starts from it).
    #[arg(long)]
    pub save_state: Option<PathBuf>,
    #[command(flatten)]
    pub gdb: GdbArgs,
    /// Stop when an exception with this EXPEVT code (hex, e.g. `0e0`: a data address
    /// error on a read) is raised, with the CPU put back before the instruction that
    /// raised it. With `--gdb` (and no `--seconds`) the run is at full speed up to
    /// there and GDB is waited for then.
    #[arg(long, value_parser = parse_hex)]
    pub stop_at_exception: Option<u32>,
    /// The host address the Broadband Adapter's network is reached at: dcload-ip's
    /// ports there lead to the emulated console (`dc-tool-ip -t ADDR`; `net.rs`).
    #[arg(long, default_value = "127.0.0.2")]
    pub net: std::net::Ipv4Addr,
    /// No Broadband Adapter in the expansion port.
    #[arg(long)]
    pub no_bba: bool,
    /// The real-time clock's reading at power-on, in Unix seconds (the host's clock
    /// without this). The console's software reads it, so only runs with the same
    /// reading repeat cycle for cycle.
    #[arg(long)]
    pub clock: Option<u64>,
    /// Start the RAM refresh timer this many CPU cycles on (mod its period, 3,008):
    /// where it stands when software starts is not observable on the console, and
    /// timing-sensitive programs may depend on it. 0 by default.
    #[arg(long, default_value_t = 0)]
    pub refresh_phase: u64,
    /// Start the AICA's count of samples from this number (its timers' prescaler and
    /// the envelopes' even-sample steps go by it): as `--refresh-phase`. 0 by default.
    #[arg(long, default_value_t = 0)]
    pub aica_phase: u64,
    /// Write the flash back to `--flash` when the run ends, if the console changed it
    /// (the boot ROM's settings: date, language, sound). Off by default, so a dump
    /// is only changed when asked.
    #[arg(long)]
    pub save_flash: bool,
    #[command(flatten)]
    pub video: VideoArgs,
    /// Without the window (`--cli`, or no display), run at the console's speed
    /// (`live.rs`): 199.5 MHz of CPU cycles a wall-clock second, slower only where the
    /// host cannot keep up (the speed is printed). Without `--seconds` it runs until
    /// stopped. The window always runs so.
    #[arg(long, conflicts_with = "gdb")]
    pub realtime: bool,
}

/// `boot`'s video recording.
#[derive(Args)]
pub(crate) struct VideoArgs {
    /// Record what the console shows to this video file (through ffmpeg: H.264, the
    /// container from the name, e.g. boot.mp4), a frame per field at the console's
    /// field rate (`video.rs`).
    #[arg(long)]
    video: Option<PathBuf>,
    /// Record the whole visible raster, the border round the image included.
    #[arg(long)]
    video_border: bool,
    /// The video's size, WxH: each picture is centred on it (default 640x480, or
    /// 720x480 with --video-border).
    #[arg(long)]
    video_size: Option<String>,
    /// How the video is encoded: `standard`, H.264 in software at the canvas's size;
    /// `lossless`, every pixel kept (RGB H.264, QP 0) at the canvas's size, with FLAC
    /// sound, to edit or encode again; `direct`, straight to the final codec, size and
    /// quality through a hardware encoder (`accucast video-probe` lists those that work).
    #[arg(long, requires = "video", default_value = "standard", value_parser = options::VIDEO_MODES)]
    video_mode: String,
    /// With `--video-mode direct`: the hardware encoder, by ffmpeg's name (`hevc_nvenc`,
    /// `av1_vaapi`, or with a VAAPI device, `h264_vaapi:/dev/dri/renderD129`); `auto`, the
    /// first that works for `--video-codec`.
    #[arg(long, requires = "video")]
    video_encoder: Option<String>,
    /// With `--video-mode direct`: the codec (default H.264).
    #[arg(long, requires = "video", value_enum)]
    video_codec: Option<encoders::Codec>,
    /// With `--video-mode direct`: the quality against the file's size.
    #[arg(long, requires = "video", value_enum)]
    video_quality: Option<encoders::Quality>,
    /// With `--video-mode direct`: the canvas scaled up this many times (1-4), each console
    /// pixel a square block. 3 makes 640x480 1920x1440; video sites show 60 frames a
    /// second only from 720 lines up, and give 1440 lines more bitrate.
    #[arg(long, requires = "video")]
    video_scale: Option<u32>,
    /// The video's sound: `aac` (192 kb/s, the default), `opus`, `flac` (lossless: decoded,
    /// the DAC's samples exactly; the default with `--video-mode lossless`) or `mp3`.
    #[arg(long, requires = "video", value_enum)]
    video_audio: Option<encoders::AudioCodec>,
    /// The same as `--video-audio flac`.
    #[arg(long, requires = "video", conflicts_with = "video_audio")]
    video_flac: bool,
}

impl VideoArgs {
    /// The video to record, if `--video` names one.
    fn video(self) -> Result<Option<options::Video>> {
        let VideoArgs { video, video_border, video_size, video_mode, video_encoder, video_codec, video_quality, video_scale, video_audio, video_flac } = self;
        let mode = match video_mode.as_str() {
            "direct" => options::VideoMode::Direct(options::Direct {
                encoder: video_encoder,
                codec: video_codec,
                quality: video_quality.unwrap_or_default(),
                scale: video_scale.unwrap_or(1),
            }),
            m => {
                anyhow::ensure!(
                    video_encoder.is_none() && video_codec.is_none() && video_quality.is_none() && video_scale.is_none(),
                    "--video-encoder, --video-codec, --video-quality and --video-scale are for --video-mode direct"
                );
                if m == "lossless" { options::VideoMode::Lossless } else { options::VideoMode::Standard }
            }
        };
        let sound = if video_flac { Some(encoders::AudioCodec::Flac) } else { video_audio };
        Ok(match video {
            Some(path) => Some(options::Video { path, border: video_border, size: options::parse_size(video_size.as_deref(), video_border)?, mode, audio: sound }),
            None => None,
        })
    }
}

/// `boot`'s developer flags: the same for every boot the window makes, and only on the
/// command line.
#[derive(Clone)]
pub(crate) struct Dev {
    /// Steps to stop after (`--max-steps`); `None`, no limit.
    pub max_steps: Option<u64>,
    pub seconds: Option<f64>,
    pub trace: usize,
    pub dump_ram: Option<PathBuf>,
    pub audio: Option<PathBuf>,
    pub gdb: Option<(u16, u64)>,
    /// An EXPEVT code to stop at (`--stop-at-exception`).
    pub stop_at: Option<u32>,
    /// A script of controller input (`--input`).
    pub input: Option<PathBuf>,
    /// A script to write from the controllers' input (`--record-input`).
    pub record_input: Option<PathBuf>,
    /// Where the refresh timer and the AICA's sample count start (`--refresh-phase`,
    /// `--aica-phase`).
    pub phases: (u64, u64),
    /// A save state to start from, and one to write at the end (`--load-state`,
    /// `--save-state`).
    pub load_state: Option<PathBuf>,
    pub save_state: Option<PathBuf>,
}

impl Dev {
    /// `boot`'s defaults: what the window's own boots run with.
    pub fn window() -> Dev {
        Dev { max_steps: None, seconds: None, trace: BOOT_TRACE, dump_ram: None, audio: None, gdb: None, stop_at: None, input: None, record_input: None, phases: (0, 0), load_state: None, save_state: None }
    }
}

fn parse_hex(s: &str) -> Result<u32, std::num::ParseIntError> {
    u32::from_str_radix(s.trim_start_matches("0x"), 16)
}

/// `boot`'s flags as what to boot and how to run it, and whether `--realtime` is among them.
pub(crate) fn boot_flags(a: BootArgs, core: String) -> Result<(Options, Dev, bool)> {
    let BootArgs { program, console, max_steps, seconds, trace, dump_ram, audio, input, record_input, load_state, save_state, gdb, stop_at_exception, net, no_bba, clock, refresh_phase, aica_phase, save_flash, video, realtime } = a;
    let ports = console.ports()?;
    let ConsoleArgs { bios, disc, drive, flash, .. } = console;
    let program = program.program()?;
    let disc = disc.or_else(|| program.is_none().then(default_disc));
    let o = Options { bios, flash, disc, program, drive, core, clock, save_flash, ports, net: (!no_bba).then_some(net), video: video.video()?, replay: None };
    let dev = Dev { max_steps, seconds, trace, dump_ram, audio, gdb: gdb.port(), stop_at: stop_at_exception, input, record_input, phases: (refresh_phase, aica_phase), load_state, save_state };
    Ok((o, dev, realtime))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window's boots run with `boot`'s own defaults.
    #[test]
    fn the_windows_boots_run_with_boots_defaults() {
        let Some(Cmd::Boot(a)) = Cli::try_parse_from(["accucast", "boot"]).unwrap().cmd else { panic!("not boot") };
        let (_, dev, _) = boot_flags(a, "ref".into()).unwrap();
        let window = Dev::window();
        assert_eq!((dev.max_steps, dev.trace, dev.seconds, dev.phases), (window.max_steps, window.trace, window.seconds, window.phases));
    }

    /// `run` and `boot` take the console's and the debugger's flags alike.
    #[test]
    fn run_and_boot_share_the_consoles_flags() {
        let flags = ["--bios", "/b/rom.bin", "--disc", "/d/x.gdi", "--drive", "katana", "--flash", "/b/f.bin", "--pads", "2", "--vmu", "/v.vmu", "--gdb", "1234", "--gdb-from", "9"];
        let parse = |cmd: &[&'static str]| Cli::try_parse_from(["accucast"].iter().chain(cmd).chain(&flags)).unwrap().cmd;
        let Some(Cmd::Run(r)) = parse(&["run", "a.elf"]) else { panic!("not run") };
        let Some(Cmd::Boot(b)) = parse(&["boot"]) else { panic!("not boot") };
        for c in [&r.console, &b.console] {
            assert_eq!((c.bios.to_str(), c.disc.as_ref().and_then(|d| d.to_str()), c.drive.as_str(), c.flash.to_str(), c.pads), (Some("/b/rom.bin"), Some("/d/x.gdi"), "katana", Some("/b/f.bin"), 2));
            assert_eq!(c.ports().unwrap(), options::first_ports(2, Vmu::Card("/v.vmu".into())));
        }
        assert_eq!((r.gdb.port(), b.gdb.port()), (Some((1234, 9)), Some((1234, 9))));
    }

    /// `--elf` takes dc-tool's letters after it, as KOS's Makefiles give them, and leaves the
    /// drive empty unless a disc is named.
    #[test]
    fn a_program_to_boot() {
        let boot = |flags: &[&str]| {
            let Cmd::Boot(a) = Cli::try_parse_from(["accucast", "boot"].iter().chain(flags)).map_err(|e| e.to_string())?.cmd.unwrap() else { panic!("not boot") };
            boot_flags(a, "ref".into()).map(|b| b.0).map_err(|e| e.to_string())
        };
        let program = |pc_root: Option<&str>, dcload| Some(options::Program { elf: "a.elf".into(), pc_root: pc_root.map(Into::into), dcload });
        let o = boot(&["--elf", "a.elf"]).unwrap();
        assert_eq!((o.program, o.disc), (program(None, true), None));
        assert_eq!(boot(&["--elf", "a.elf", "--disc", "g.gdi"]).unwrap().disc, Some("g.gdi".into()));
        for flags in [["--elf", "a.elf", "-m", "."], ["--elf", "a.elf", "-c", "."], ["--elf", "a.elf", "--pc-root", "."]] {
            assert_eq!(boot(&flags).unwrap().program, program(Some("."), true));
        }
        assert_eq!(boot(&["--elf", "a.elf", "-n"]).unwrap().program, program(None, false));
        // Without one the disc is what it always was.
        let o = boot(&[]).unwrap();
        assert_eq!((o.program, o.disc), (None, Some(default_disc())));
        assert!(boot(&["-m", "."]).is_err());
        assert!(boot(&["--elf", "a.elf", "-m", "/no/such/folder"]).is_err());
    }

    fn console(flags: &[&str]) -> Result<ConsoleArgs, clap::Error> {
        Cli::try_parse_from(["accucast", "boot"].iter().chain(flags)).map(|c| match c.cmd {
            Some(Cmd::Boot(b)) => b.console,
            _ => panic!("not boot"),
        })
    }

    /// Each port's controller and VMU by the flags.
    #[test]
    fn ports_by_their_flags() {
        let ports = |flags: &[&str]| console(flags).unwrap().ports().unwrap();
        assert_eq!(ports(&[]), options::first_ports(1, Vmu::None));
        assert_eq!(ports(&["--pads", "0", "--vmu-blank"]), options::first_ports(0, Vmu::Blank));
        // (`./B=x` is port A's, by a file's name: a second card for it.)
        assert!(console(&["--vmu", "/a.vmu", "--vmu", "./B=x"]).unwrap().ports().is_err());
        let p = ports(&["--ports", "AC", "--vmu", "/a.vmu", "--vmu", "c=/c d.vmu", "--vmu-blank-in", "CD", "--vmu-blank"]);
        assert_eq!(p.clone().map(|p| p.pad), [true, false, true, false]);
        assert_eq!(p.map(|p| p.vmu), [Vmu::Card("/a.vmu".into()), Vmu::None, Vmu::Card("/c d.vmu".into()), Vmu::Blank]);
        assert_eq!(ports(&["--vmu", "./B=x"])[0].vmu, Vmu::Card("./B=x".into()));
        assert_eq!(ports(&["--ports", "AC", "--vmu", "/x.vmu", "--vmu-blank-in", "C"])[2], Port { pad: true, vmu: Vmu::Blank });
        assert_eq!(ports(&["--ports", ""]).map(|p| p.pad), [false; 4]);
        assert!(console(&["--vmu", "B="]).unwrap().ports().is_err());
        assert!(console(&["--vmu", "B=x", "--vmu", "b=y"]).unwrap().ports().is_err());
        assert!(console(&["--ports", "AE"]).is_err());
        assert!(console(&["--pads", "5"]).is_err());
        assert!(console(&["--pads", "2", "--ports", "A"]).is_err());
    }
}
