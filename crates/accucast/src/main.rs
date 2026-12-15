use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::path::PathBuf;

mod encoders;
mod gdb;
mod gui;
mod live;
mod net;
mod options;
mod present;
mod settings;
mod video;

use options::{Options, Vmu, default_bios, default_disc, default_flash};

/// Steps the boot ROM gets to reach its first GD-ROM call.
const ROM_STEPS: u64 = 200_000_000;

#[derive(Parser)]
#[command(name = "accucast", about = "Cycle-accurate Dreamcast emulator")]
struct Cli {
    /// Without one the window opens with no console running and its menu up, to pick a disc
    /// and boot it.
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Run without the window, in the terminal alone: `boot` then runs as fast as the host
    /// goes (`boot --realtime`: at the console's speed), with no keyboard or gamepad, to its
    /// `--seconds`. Without `--cli`, `accucast` and `accucast boot` open the window; where
    /// there is no display to open it on they say so and run as with `--cli`. The other
    /// subcommands, and `boot --gdb`, never open one.
    #[arg(long, global = true)]
    cli: bool,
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
    fn core(&self) -> String {
        self.core.clone().unwrap_or_else(|| options::DEFAULT_CORE.into())
    }

    /// The window's settings file, if it has one ([`settings`]).
    fn settings_path(&self) -> Option<PathBuf> {
        if self.no_settings { None } else { self.settings.clone().or_else(settings::default_path) }
    }

    /// What the window's menu starts from: `boot`'s defaults with no disc, the settings file
    /// over them, and `--core` over that.
    fn window_defaults(&self, path: Option<&std::path::Path>) -> Options {
        let mut o = settings::load(path, Options::no_disc(&self.core()));
        if let Some(c) = &self.core {
            o.core = c.clone();
        }
        o
    }
}

/// A machine with the CPU core `core` (one of [`options::CORES`]).
fn new_machine(core: &str) -> Result<Machine<System>> {
    let mut m = Machine::new(System::new()?);
    if core != "ref" {
        let mut f = accucast_core::sh4::fast::FastCore::new();
        f.jit = core == "fast";
        f.no_chain = std::env::var_os("ACCUCAST_NO_CHAIN").is_some();
        m.fast = Some(Box::new(f));
    }
    Ok(m)
}

#[derive(Subcommand)]
enum Cmd {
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
    Run {
        elf: PathBuf,
        /// The boot ROM image (2 MB): the machine does not run without one.
        #[arg(long, default_value_os_t = default_bios())]
        bios: PathBuf,
        /// Run the boot ROM from reset until it first looks for a disc, then start the
        /// program, which then calls the ROM's own syscalls. Without it the ROM's code does
        /// not run and its syscalls are served in Rust. (Until the GD-ROM drive is
        /// modelled, KOS waits forever in its CD-ROM start-up this way.)
        #[arg(long)]
        rom_boot: bool,
        /// The disc in the drive: a `.gdi` file (a GD-ROM), a DiscJuggler `.cdi` image (a CD-R,
        /// presented as a CD; `accucast_core::gdrom::cdi`), or a directory with `disc.txt` and
        /// its tracks (`accucast_core::gdrom::Disc`).
        #[arg(long, default_value_os_t = default_disc())]
        disc: PathBuf,
        /// Whose timing the GD-ROM drive has (`accucast_core::gdrom::Profile`): `gdemu`, the
        /// GDemu on the HIL console, as measured; `katana`, Sega's GD-M "Real Katana Speed"
        /// model, from its firmware (CAV speed by LBA, readahead), not measured on our
        /// console; `unlimited`, the GD-M's "No Speed Restrictions"; `hw`, a physical drive's
        /// published 4x and 6x-12x through the GD-M model, with a provisional seek time from
        /// its published access time (250 ms at 1/3 stroke; not measured).
        #[arg(long, default_value = "gdemu", value_parser = accucast_core::gdrom::Profile::NAMES)]
        drive: String,
        /// The console's flash image (128 KB).
        #[arg(long, default_value_os_t = default_flash())]
        flash: PathBuf,
        /// Host directory the program's `/pc` maps to (dc-tool maps it to `/`).
        /// Without it, opening `/pc` files fails.
        #[arg(long)]
        pc_root: Option<PathBuf>,
        /// Stop after this many steps.
        #[arg(long, default_value_t = 500_000_000)]
        max_steps: u64,
        /// On stop, print the last N program counters.
        #[arg(long, default_value_t = 32)]
        trace: usize,
        /// Controllers plugged into ports A, B, ... (0-4). The HIL console has one, in
        /// port A, and no VMU.
        #[arg(long, default_value_t = 1)]
        pads: usize,
        /// A VMU in port A's first slot with this 128 KB card image, read if it exists
        /// and written back when the program changed it.
        #[arg(long)]
        vmu: Option<PathBuf>,
        /// A VMU in A1 with a freshly formatted card, thrown away afterwards (the
        /// earlier captures, such as cache_suite's, had one).
        #[arg(long)]
        vmu_blank: bool,
        /// On stop, say how much of the program's time its blocks decide on their own
        /// (`accucast_core::sh4::timing::BlockStats`).
        #[arg(long)]
        block_stats: bool,
        /// Write the PCs of instructions executed from step `--record-from` on, as runs of
        /// consecutive addresses, and the code they ran (for the core experiments); beside it
        /// `.io` (loads from outside RAM), `.r15` (R15 at each run) and `.irq` (when each
        /// interrupt taken was first pending, and the address it interrupted).
        #[arg(long)]
        record: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        record_from: u64,
        /// On stop, write the CPU's registers and system RAM (as the CPU sees it, through
        /// the operand cache), then QACR0 and QACR1, to this file (for the core experiments).
        #[arg(long)]
        snapshot: Option<PathBuf>,
        /// Serve GDB on this TCP port (127.0.0.1) before running: the interpreter runs one
        /// step at a time under it (`gdb.rs`). When GDB detaches the machine runs on.
        #[arg(long)]
        gdb: Option<u16>,
        /// With `--gdb`: run this many steps at full speed first, then wait for GDB.
        #[arg(long, default_value_t = 0)]
        gdb_from: u64,
        /// Write what the console plays (the AICA's DAC, 44100 Hz stereo, from the start)
        /// to this WAV file when the run ends.
        #[arg(long)]
        audio: Option<PathBuf>,
        /// On stop, write system RAM (16 MB, as the CPU sees it) to this file (for a
        /// program that leaves its results in RAM for dc-tool to fetch).
        #[arg(long)]
        dump_ram: Option<PathBuf>,
        /// Controller input played at set console times from this script: a line per
        /// change, such as `20 press X`, `25.5 release X`, `30 tap A`, `32 B hold START`
        /// (`accucast_core::maple::script` has every form). Times count from the program's start.
        #[arg(long)]
        input: Option<PathBuf>,
    },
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
    Boot {
        /// The boot ROM image (2 MB).
        #[arg(long, default_value_os_t = default_bios())]
        bios: PathBuf,
        /// The disc in the drive: a `.gdi` file (a GD-ROM), a DiscJuggler `.cdi` image (a CD-R,
        /// presented as a CD; `accucast_core::gdrom::cdi`), or a directory with `disc.txt` and
        /// its tracks (`accucast_core::gdrom::Disc`).
        #[arg(long, default_value_os_t = default_disc())]
        disc: PathBuf,
        /// Whose timing the GD-ROM drive has (`accucast_core::gdrom::Profile`): `gdemu`, the
        /// GDemu on the HIL console, as measured; `katana`, Sega's GD-M "Real Katana Speed"
        /// model, from its firmware (CAV speed by LBA, readahead), not measured on our
        /// console; `unlimited`, the GD-M's "No Speed Restrictions"; `hw`, a physical drive's
        /// published 4x and 6x-12x through the GD-M model, with a provisional seek time from
        /// its published access time (250 ms at 1/3 stroke; not measured).
        #[arg(long, default_value = "gdemu", value_parser = accucast_core::gdrom::Profile::NAMES)]
        drive: String,
        /// The console's flash image (128 KB).
        #[arg(long, default_value_os_t = default_flash())]
        flash: PathBuf,
        /// Stop after this many steps.
        #[arg(long, default_value_t = 50_000_000)]
        max_steps: u64,
        /// Stop once the console has run this long (its own time: CPU cycles at 199.5
        /// MHz), however many steps that takes; progress every 5 seconds of it.
        #[arg(long, conflicts_with = "gdb")]
        seconds: Option<f64>,
        /// On stop, print the last N program counters.
        #[arg(long, default_value_t = 64)]
        trace: usize,
        /// On stop, write system RAM (16 MB, as the CPU sees it) to this file.
        #[arg(long)]
        dump_ram: Option<PathBuf>,
        /// On stop, write what the console played (the AICA's DAC, 44100 Hz stereo, from
        /// power-on) to this WAV file (`--video` with `--video-audio flac` puts the same samples,
        /// losslessly, in the video).
        #[arg(long)]
        audio: Option<PathBuf>,
        /// Controller input played at set console times from this script: a line per
        /// change, such as `20 press X`, `25.5 release X`, `30 tap A`, `32 B hold START`
        /// (`accucast_core::maple::script` has every form). Times count from power-on. A
        /// line `20.5 save boot.state` writes the console's state to a file at that time
        /// (for `--load-state`; a relative path is from the script's folder). A time can
        /// also be `@` and the SH-4 cycle itself (`@3591000000 press START`), which is exact.
        #[arg(long)]
        input: Option<PathBuf>,
        /// Write the controllers' input down to this file as an `--input` script, each
        /// change at the SH-4 cycle of the Maple transfer that first read it: played back
        /// with the flags its first lines give, the console gets the same input cycle for
        /// cycle. With the window or `--realtime` it is what the player did (the window's
        /// Console menu starts and stops one too); with `--input`, that script with its
        /// times made exact. Started after power-on (`--load-state`), it writes the
        /// console's state then beside it (`.state`) for the replay to start from.
        #[arg(long)]
        record_input: Option<PathBuf>,
        /// Start from this save state (`--save-state`, or a `save` line in `--input`)
        /// instead of power-on: the console as it was then, with this run's devices
        /// (give the flags the state's run had: the same disc, `--pads`, `--vmu`, BBA or
        /// not). `--seconds` still counts from power-on.
        #[arg(long)]
        load_state: Option<PathBuf>,
        /// Write the console's state to this file when the run ends (zstd-compressed;
        /// `--load-state` starts from it).
        #[arg(long)]
        save_state: Option<PathBuf>,
        /// Serve GDB on this TCP port (127.0.0.1) before running: the interpreter runs one
        /// step at a time under it (`gdb.rs`). When GDB detaches the machine runs on. A
        /// run under the debugger has no window, as with `--cli`.
        #[arg(long)]
        gdb: Option<u16>,
        /// With `--gdb`: run this many steps at full speed first, then wait for GDB.
        #[arg(long, default_value_t = 0)]
        gdb_from: u64,
        /// Stop when an exception with this EXPEVT code (hex, e.g. `0e0`: a data address
        /// error on a read) is raised, with the CPU put back before the instruction that
        /// raised it. With `--gdb` (and no `--seconds`) the run is at full speed up to
        /// there and GDB is waited for then.
        #[arg(long, value_parser = parse_hex)]
        stop_at_exception: Option<u32>,
        /// The host address the Broadband Adapter's network is reached at: dcload-ip's
        /// ports there lead to the emulated console (`dc-tool-ip -t ADDR`; `net.rs`).
        #[arg(long, default_value = "127.0.0.2")]
        net: std::net::Ipv4Addr,
        /// No Broadband Adapter in the expansion port.
        #[arg(long)]
        no_bba: bool,
        /// The real-time clock's reading at power-on, in Unix seconds (the host's clock
        /// without this). The console's software reads it, so only runs with the same
        /// reading repeat cycle for cycle.
        #[arg(long)]
        clock: Option<u64>,
        /// Start the RAM refresh timer this many CPU cycles on (mod its period, 3,008):
        /// where it stands when software starts is not observable on the console, and
        /// timing-sensitive programs may depend on it. 0 by default.
        #[arg(long, default_value_t = 0)]
        refresh_phase: u64,
        /// Start the AICA's count of samples from this number (its timers' prescaler and
        /// the envelopes' even-sample steps go by it): as `--refresh-phase`. 0 by default.
        #[arg(long, default_value_t = 0)]
        aica_phase: u64,
        /// Write the flash back to `--flash` when the run ends, if the console changed it
        /// (the boot ROM's settings: date, language, sound). Off by default, so a dump
        /// is only changed when asked.
        #[arg(long)]
        save_flash: bool,
        /// Controllers plugged into ports A, B, ... (0-4), as for `run`.
        #[arg(long, default_value_t = 1)]
        pads: usize,
        /// A VMU in A1 with this card image, as for `run`.
        #[arg(long)]
        vmu: Option<PathBuf>,
        /// A VMU in A1 with a fresh card, as for `run`.
        #[arg(long)]
        vmu_blank: bool,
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
        /// Without the window (`--cli`, or no display), run at the console's speed
        /// (`live.rs`): 199.5 MHz of CPU cycles a wall-clock second, slower only where the
        /// host cannot keep up (the speed is printed). Without `--seconds` it runs until
        /// stopped. The window always runs so.
        #[arg(long, conflicts_with = "gdb")]
        realtime: bool,
    },
}

/// `boot`'s developer flags: the same for every boot the window makes, and only on the
/// command line.
#[derive(Clone)]
struct Dev {
    max_steps: u64,
    seconds: Option<f64>,
    trace: usize,
    dump_ram: Option<PathBuf>,
    audio: Option<PathBuf>,
    gdb: Option<(u16, u64)>,
    /// An EXPEVT code to stop at (`--stop-at-exception`).
    stop_at: Option<u32>,
    /// A script of controller input (`--input`).
    input: Option<PathBuf>,
    /// A script to write from the controllers' input (`--record-input`).
    record_input: Option<PathBuf>,
    /// Where the refresh timer and the AICA's sample count start (`--refresh-phase`,
    /// `--aica-phase`).
    phases: (u64, u64),
    /// A save state to start from, and one to write at the end (`--load-state`,
    /// `--save-state`).
    load_state: Option<PathBuf>,
    save_state: Option<PathBuf>,
}

impl Dev {
    /// `boot`'s defaults: what the window's own boots run with.
    fn window() -> Dev {
        Dev { max_steps: 50_000_000, seconds: None, trace: 64, dump_ram: None, audio: None, gdb: None, stop_at: None, input: None, record_input: None, phases: (0, 0), load_state: None, save_state: None }
    }
}

fn parse_hex(s: &str) -> Result<u32, std::num::ParseIntError> {
    u32::from_str_radix(s.trim_start_matches("0x"), 16)
}

fn main() -> Result<()> {
    #[cfg(target_os = "macos")]
    macos_vulkan_env();
    let mut cli = Cli::parse();
    let core = cli.core();
    let settings_path = cli.settings_path();
    let keep = {
        let path = settings_path.clone();
        move |o: &Options| settings::save(path.as_deref(), o)
    };
    let Some(cmd) = cli.cmd.take() else {
        let screen = match screen(cli.cli) {
            Ok(s) => s,
            Err(why) => {
                use clap::CommandFactory;
                let why = why.map_or("without the window".into(), |w| format!("no window ({w}): without one"));
                Cli::command().error(clap::error::ErrorKind::MissingSubcommand, format!("{why} there is nothing to run. Give a subcommand: `accucast boot --disc GAME.gdi` boots a disc")).exit();
            }
        };
        let dev = Dev::window();
        let defaults = cli.window_defaults(settings_path.as_deref());
        return gui::run(screen, None, defaults, keep, move |o: &Options, live| boot(o, &dev, Some(live)));
    };
    // The console in the window, or with none (`--cli`, nowhere to open one, or under the
    // debugger, which stops and steps the run): in real time or as fast as the host goes.
    let launch = |o: Options, dev: Dev, realtime: bool| -> Result<()> {
        let screen = screen(cli.cli || dev.gdb.is_some()).map_err(|why| {
            if let Some(w) = why {
                eprintln!("no window ({w}): running without one, as with --cli");
            }
        });
        if let Ok(screen) = screen {
            let defaults = cli.window_defaults(settings_path.as_deref());
            gui::run(screen, Some(o), defaults, keep, move |o: &Options, live| boot(o, &dev, Some(live)))
        } else if realtime {
            let (mut live, _commands) = live::Live::new();
            live.report = true;
            boot(&o, &dev, Some(live))
        } else {
            boot(&o, &dev, None)
        }
    };
    match cmd {
        Cmd::VkProbe => vk_probe()?,
        Cmd::VideoProbe => print!("{}", encoders::report(&encoders::probe_and_keep()?)),
        Cmd::StateDiff { a, b } => {
            let read = |p: &PathBuf| -> Result<Vec<u8>> { Ok(zstd::decode_all(std::fs::read(p).with_context(|| format!("reading {}", p.display()))?.as_slice())?) };
            let d = accucast_pvr::system::diff_states(&read(&a)?, &read(&b)?).map_err(|e| anyhow::anyhow!("{e}"))?;
            if d.is_empty() {
                println!("the same");
            }
            for l in d {
                println!("{l}");
            }
        }
        Cmd::Run { elf, bios, rom_boot, disc, drive, flash, pc_root, max_steps, trace, pads, vmu, vmu_blank, block_stats, record, record_from, snapshot, gdb, gdb_from, audio, dump_ram, input } => {
            run(&core, &elf, &bios, rom_boot, (&disc, drive_profile(&drive)), &flash, pc_root, max_steps, trace, pads, Vmu::from_flags(vmu, vmu_blank), block_stats, record.map(|p| (p, record_from)), snapshot, gdb.map(|p| (p, gdb_from)), audio, dump_ram, input)?
        }
        cmd @ Cmd::Boot { .. } => {
            let (o, dev, realtime) = boot_flags(cmd, core)?;
            launch(o, dev, realtime)?
        }
        Cmd::Play { script, seconds } => {
            let o = replay_of(&script, &core)?;
            let dev = Dev { seconds: seconds.or_else(|| recording_end(&script)), ..Dev::window() };
            launch(o, dev, false)?
        }
    }
    Ok(())
}

/// The window to run in, open; or why the run is without one: asked for (`cli`: `None`), or
/// there is nowhere to open a window (what failed).
fn screen(cli: bool) -> Result<gui::Screen, Option<String>> {
    if cli {
        return Err(None);
    }
    gui::Screen::open().map_err(|e| Some(format!("{e:#}")))
}

/// `boot`'s flags as what to boot and how to run it, and whether `--realtime` is among them.
fn boot_flags(cmd: Cmd, core: String) -> Result<(Options, Dev, bool)> {
    let Cmd::Boot { bios, disc, drive, flash, max_steps, seconds, trace, dump_ram, audio, input, record_input, load_state, save_state, gdb, gdb_from, stop_at_exception, net, no_bba, clock, refresh_phase, aica_phase, save_flash, pads, vmu, vmu_blank, video, video_border, video_size, video_mode, video_encoder, video_codec, video_quality, video_scale, video_audio, video_flac, realtime } = cmd else {
        anyhow::bail!("not `boot`");
    };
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
    let video = match video {
        Some(path) => Some(options::Video { path, border: video_border, size: options::parse_size(video_size.as_deref(), video_border)?, mode, audio: sound }),
        None => None,
    };
    let o = Options { bios, flash, disc: Some(disc), drive, core, clock, save_flash, pads, vmu: Vmu::from_flags(vmu, vmu_blank), net: (!no_bba).then_some(net), video, replay: None };
    let dev = Dev { max_steps, seconds, trace, dump_ram, audio, gdb: gdb.map(|p| (p, gdb_from)), stop_at: stop_at_exception, input, record_input, phases: (refresh_phase, aica_phase), load_state, save_state };
    Ok((o, dev, realtime))
}

fn vk_probe() -> Result<()> {
    println!("tile shared memory budget: {} / {} bytes",
        accucast_pvr::tile_budget::TOTAL_BYTES, accucast_pvr::tile_budget::SMEM_LIMIT);
    for d in accucast_pvr::probe::probe()? {
        println!(
            "{} ({:?}) Vulkan {}.{}.{}  smem={}  wg_inv={}  subgroup={}  int16={} int64={}  baseline={}",
            d.name, d.device_type, d.api_version.0, d.api_version.1, d.api_version.2,
            d.max_compute_shared_memory, d.max_workgroup_invocations, d.subgroup_size,
            d.shader_int16, d.shader_int64,
            if d.meets_baseline() { "OK" } else { "FAIL" }
        );
    }
    Ok(())
}

/// Read the boot ROM image: the machine does not run without one.
fn read_bios(path: &PathBuf) -> Result<Vec<u8>> {
    let image = std::fs::read(path).with_context(|| format!("reading the boot ROM {} (the console does not start without one; without --bios it is looked for in bios/ in the current directory, then in $DC_BIOS_DIR)", path.display()))?;
    anyhow::ensure!(image.len() == accucast_core::memmap::BOOT_ROM_SIZE, "{}: a boot ROM image is {} bytes, not {}", path.display(), accucast_core::memmap::BOOT_ROM_SIZE, image.len());
    Ok(image)
}

/// Run the machine for at most `max_steps`, under GDB first if a port is given (the
/// observer then sees only what runs after GDB detaches).
fn run_under_gdb(m: &mut Machine<System>, gdb: Option<(u16, u64)>, max_steps: u64, observe: impl FnMut(&accucast_core::sh4::Cpu, u64)) -> Result<Stop> {
    if let Some((port, from)) = gdb {
        if from > 0 {
            let stop = m.run(from);
            if stop != Stop::Limit {
                return Ok(stop);
            }
        }
        match gdb::serve(m, port)? {
            gdb::End::Machine(s) => return Ok(s),
            gdb::End::Killed => return Ok(Stop::Limit),
            gdb::End::Detached => {}
        }
    }
    if m.fast.is_some() {
        return Ok(m.run(max_steps));
    }
    Ok(m.run_with(max_steps, observe))
}

fn read_flash(path: &PathBuf) -> Result<Vec<u8>> {
    let image = std::fs::read(path).with_context(|| format!("reading the flash image {} (without --flash it is looked for in bios/ in the current directory, then in $DC_BIOS_DIR)", path.display()))?;
    anyhow::ensure!(image.len() == accucast_core::memmap::FLASH_SIZE, "{}: a flash image is {} bytes, not {}", path.display(), accucast_core::memmap::FLASH_SIZE, image.len());
    Ok(image)
}

fn read_disc(dir: &std::path::Path) -> Result<accucast_core::gdrom::Disc> {
    accucast_core::gdrom::Disc::load(dir).with_context(|| format!("reading the disc {}", dir.display()))
}

/// `--drive`'s profile (its value parser has checked the name).
fn drive_profile(name: &str) -> accucast_core::gdrom::Profile {
    accucast_core::gdrom::Profile::named(name).expect("--drive takes only the profiles' names")
}

/// A drive with the disc in it, timed by `profile`.
fn drive(disc: &std::path::Path, profile: accucast_core::gdrom::Profile) -> Result<accucast_core::gdrom::Gdrom> {
    let mut g = accucast_core::gdrom::Gdrom::new(Some(read_disc(disc)?));
    g.profile = profile;
    Ok(g)
}

/// The emulated Broadband Adapter's MAC address: Sega's prefix, as on the adapters.
const BBA_MAC: [u8; 6] = [0x00, 0xD0, 0xF1, 0x00, 0x00, 0x01];

/// Power the console on with `o` and run it: as fast as it goes, or in real time with
/// `live` (whose commands then end it).
fn boot(o: &Options, dev: &Dev, mut live: Option<live::Live<Machine<System>>>) -> Result<()> {
    let Dev { max_steps, seconds, trace, ref dump_ram, ref audio, gdb, stop_at, ref input, ref record_input, phases, ref load_state, ref save_state } = *dev;
    // A recording to play is its own script, state and phases.
    let (input, load_state, phases) = match &o.replay {
        Some(r) => (Some(&r.input), r.state.as_ref(), r.phases),
        None => (input.as_ref(), load_state.as_ref(), phases),
    };
    let _ = PHASES.set(phases);
    let pads = o.pads;
    let image = read_bios(&o.bios)?;
    let mut m = new_machine(&o.core)?;
    let (refresh_phase, aica_phase) = phases;
    if refresh_phase != 0 {
        m.bus.bsc.set_refresh_phase(refresh_phase);
    }
    if aica_phase != 0 {
        m.mem().dc.aica.inspect(move |c| c.power_on = aica_phase);
    }
    if let Some(unix) = o.clock {
        m.mem().dc.rtc = accucast_core::rtc::Rtc::new((unix + accucast_core::rtc::UNIX_DELTA) as u32);
    }
    let (card, mut pad_of) = plug_maple(&mut m, pads, &o.vmu)?;
    if let Some(pad) = live.as_ref().and_then(|l| l.pad.clone())
        && pads > 0
    {
        m.mem().dc.maple.ports[0] = Some(Box::new(accucast_core::maple::controller::Controller::with_pad(pad.clone())));
        pad_of[0] = Some(pad);
    }
    let mut saves = match input {
        Some(p) => play_input(&mut m, p, pad_of)?,
        None => Vec::new(),
    };
    m.mem().dc.load_rom(&image);
    let mut sound = None;
    let mut shown: Vec<Box<dyn accucast_core::display::Display>> = Vec::new();
    let mut area = accucast_core::display::Area::Image;
    if let Some(v) = &o.video {
        let rec = video::Recorder::new(v)?;
        sound = Some(rec.audio());
        m.mem().dc.aica.record_audio();
        if v.border {
            area = accucast_core::display::Area::Raster;
        }
        eprintln!("recording what the console shows and plays to {} ({})", v.path.display(), rec.summary);
        shown.push(Box::new(rec));
    }
    if audio.is_some() && sound.is_none() {
        sound = Some(Default::default());
        m.mem().dc.aica.record_audio();
    }
    // A live run's sound as it is made: taken after each slice, and kept for a recording
    // too if there is one.
    let speaker = live.as_mut().and_then(|l| l.sound.take());
    if speaker.is_some() && sound.is_none() {
        m.mem().dc.aica.record_audio();
    }
    shown.extend(live.as_mut().and_then(|l| l.display.take()));
    shown.extend(present::scan_log()?);
    if !shown.is_empty() {
        m.mem().dc.show(Box::new(present::Fanout(shown)), area);
    }
    m.mem().dc.gdrom = match &o.disc {
        Some(disc) => drive(disc, drive_profile(&o.drive))?,
        None => {
            let mut g = accucast_core::gdrom::Gdrom::new(None);
            g.profile = drive_profile(&o.drive);
            g
        }
    };
    m.mem().dc.load_flash(&read_flash(&o.flash)?);
    // ACCUCAST_EXTRA_DEADLINE=N: a device deadline every N cycles besides the devices'
    // own. It must change nothing; this is for hunting what does.
    if let Some(k) = std::env::var("ACCUCAST_EXTRA_DEADLINE").ok().and_then(|v| v.parse().ok()) {
        m.mem().dc.extra_deadline = Some(k);
    }
    if let Some(host) = o.net {
        let cable = net::start(host)?;
        if cable.relayed {
            eprintln!("Broadband Adapter: the console is at {host} (dc-tool-ip -t {host}); 10.0.2.15 on its LAN");
        } else {
            eprintln!("Broadband Adapter: another program (another accucast?) is listening at {host}, so host programs do not reach this console; --net ADDR gives it an address of its own");
        }
        m.mem().dc.bba = Some(accucast_core::bba::Bba::new(BBA_MAC, Some(Box::new(cable))));
    }
    if let Some(p) = load_state {
        read_state(&mut m, p)?;
    }
    saves.retain(|s| s.0 > m.cycles);
    if let Some(p) = record_input {
        eprintln!("{}", record_input_to(&mut m, p, o)?);
    }
    if !saves.is_empty() && seconds.is_none() && live.is_none() {
        anyhow::bail!("the input's save lines need --seconds");
    }
    let mut ring = vec![(0u64, 0u32, 0u32, 0u64); trace.max(1)];
    let (mut at, mut prev) = (0usize, 0u32);
    let mut exceptions = Vec::new();
    let t0 = std::time::Instant::now();
    let observe = |c: &accucast_core::sh4::Cpu, steps: u64| {
        let vec = c.pc.wrapping_sub(c.vbr);
        if c.sr & accucast_core::sh4::sr::BL != 0 && matches!(vec, 0x100 | 0x400 | 0x600) && exceptions.len() < 64 && exceptions.last().map(|e: &(u64, u32, u32, u32, u32)| e.4) != Some(c.spc) {
            exceptions.push((steps, vec, c.expevt, c.intevt, c.spc));
        }
        // Jumps only: (step, from, to), where the PC did not just move on.
        // A jump repeating the one before (a loop) counts there.
        if c.pc != prev.wrapping_add(2) && c.pc != prev {
            let len = ring.len();
            let last = &mut ring[(at + len - 1) % len];
            if at > 0 && (last.1, last.2) == (prev, c.pc) {
                last.3 += 1;
            } else {
                ring[at % len] = (steps, prev, c.pc, 1);
                at += 1;
            }
        }
        prev = c.pc;
    };
    let seconds = seconds.or(live.as_ref().map(|_| f64::INFINITY));
    m.cpu.watch_exc = stop_at;
    let stop = match seconds {
        None if stop_at.is_some() && gdb.is_some() => {
            // At full speed to the exception, then the debugger.
            let stop = m.run(max_steps);
            for (at, line) in m.bus.mem.scif.take_lines(true) {
                eprintln!("  serial {:9.4} s: {line}", at as f64 / accucast_core::spg::CPU_HZ as f64);
            }
            match stop {
                Stop::Exception { code, pc, tea } => {
                    m.before_exception();
                    m.cpu.watch_exc = None;
                    eprintln!("exception {code:03x} at {pc:08x} (address {tea:08x}) after {} steps, {:.4} s: the CPU is as before that instruction", m.steps, m.cycles as f64 / accucast_core::spg::CPU_HZ as f64);
                    run_under_gdb(&mut m, gdb.map(|(port, _)| (port, 0)), max_steps, observe)?
                }
                s => s,
            }
        }
        None => run_under_gdb(&mut m, gdb, max_steps, observe)?,
        Some(s) => {
            let hz = accucast_core::spg::CPU_HZ as f64;
            let end = (s * hz) as u64;
            let mut observe = observe;
            // Console seconds between host-time lines (`ACCUCAST_REPORT_EVERY`, default 5).
            let every = std::env::var("ACCUCAST_REPORT_EVERY").ok().and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0).unwrap_or(5.0);
            let mut next = every;
            let mut last = HostUse::now(&mut m, t0);
            loop {
                let stop = match &mut live {
                    Some(l) => match l.slice(&mut m, |m, n| run_under_gdb(m, None, n, &mut observe))? {
                        Some(stop) => stop,
                        None => break Stop::Limit,
                    },
                    // Near a save, short slices, so that it lands close to its time.
                    None => {
                        let n = saves.first().map_or(5_000_000, |s| (s.0.saturating_sub(m.cycles) / 4).clamp(1_000, 5_000_000));
                        run_under_gdb(&mut m, None, n, &mut observe)?
                    }
                };
                while saves.first().is_some_and(|s| m.cycles >= s.0) {
                    let (_, p) = saves.remove(0);
                    write_state(&mut m, &p)?;
                }
                flush_input(&mut m)?;
                if let Some(q) = &speaker {
                    let cycles = m.cycles;
                    let samples = m.mem().dc.aica.take_audio(cycles);
                    if let Some(kept) = &sound {
                        kept.lock().unwrap().extend_from_slice(&samples);
                    }
                    q.lock().unwrap().extend(samples);
                }
                let t = m.cycles as f64 / hz;
                // What the program sent down the serial port (KOS's debug output).
                let done = stop != Stop::Limit || m.cycles >= end;
                for (at, line) in m.bus.mem.scif.take_lines(done) {
                    eprintln!("  serial {:9.4} s: {line}", at as f64 / hz);
                }
                if t >= next {
                    eprintln!("{t:6.1} s console, {:6.1} s here, {} renders", t0.elapsed().as_secs_f64(), m.mem().renders);
                    let now = HostUse::now(&mut m, t0);
                    now.report(&last);
                    last = now;
                    while next <= t {
                        next += every;
                    }
                }
                if stop != Stop::Limit || m.cycles >= end {
                    break stop;
                }
            }
        }
    };
    let secs = t0.elapsed().as_secs_f64();
    if let Some(p) = save_state {
        write_state(&mut m, p)?;
    }
    if let Some(note) = stop_input(&mut m) {
        eprintln!("{note}");
    }
    eprintln!("host time, the whole run:");
    HostUse::now(&mut m, t0).report(&HostUse::default());
    if let Some(f) = &m.fast {
        eprintln!("  fast core: {:?}", f.stats);
    }
    if let Some(sound) = &sound {
        let t = m.cycles;
        // (Added to what a live run's speaker took along the way.)
        let rest = m.mem().dc.aica.take_audio(t);
        sound.lock().unwrap().extend(rest);
        if let Some(p) = audio {
            let samples = sound.lock().unwrap();
            write_wav(p, &samples)?;
            eprintln!("audio: {} samples ({:.2} s) to {}", samples.len(), samples.len() as f64 / 44100.0, p.display());
        }
    }
    if let Some(p) = dump_ram {
        write_ram(&mut m, p)?;
    }
    eprintln!("--- stopped: {stop:x?} after {} steps, {} instructions, {} cycles ({:.1} MIPS)", m.steps, m.cpu.insns, m.cycles, m.cpu.insns as f64 / secs / 1e6);
    eprintln!("pc {:08x} pr {:08x} sr {:08x} vbr {:08x} r15 {:08x} sleeping {} ccr {:08x}", m.cpu.pc, m.cpu.pr, m.cpu.sr, m.cpu.vbr, m.cpu.r[15], m.cpu.sleeping, m.bus.ccr());
    eprintln!("r {:08x?}", m.cpu.r);
    let n = ring.len().min(at);
    eprintln!("last {n} jumps:");
    for i in at - n..at {
        let (step, from, to, times) = ring[i % ring.len()];
        eprintln!("  step {step:>10} {from:08x} -> {to:08x}{}", if times > 1 { format!(" x{times}") } else { String::new() });
    }
    for (step, vec, expevt, intevt, spc) in &exceptions {
        eprintln!("  step {step:>10} vbr+{vec:03x} expevt {expevt:03x} intevt {intevt:03x} spc {spc:08x}");
    }
    for (a, t) in &m.bus.mem.touched {
        eprintln!("  on-chip {a:08x} reads {:>8} writes {:>6} last {:08x}", t.reads, t.writes, t.last_write);
    }
    for (a, k) in &m.mem().dc.unmapped {
        eprintln!("  unmapped {a:08x} {k:?}");
    }
    let g = &m.mem().dc.gdrom;
    if !g.unknown.is_empty() {
        eprintln!("GD-ROM commands not modelled: {:02x?}", g.unknown);
    }
    for (t, p) in g.history.iter().take(80) {
        eprintln!("  GD packet at {t:>12}: {p:02x?}");
    }
    eprintln!("  GD packets: {}", g.history.len());
    eprintln!("  GD drive: {}", g.describe());
    for (t, e) in g.events.iter().rev().take(12).rev() {
        eprintln!("  GD event at {t:>12}: {e}");
    }
    {
        use accucast_core::sh4::cache::PhysMem;
        let d = &mut m.mem().dc;
        let r: Vec<u32> = [0x005F_7404u32, 0x005F_7408, 0x005F_740C, 0x005F_7414, 0x005F_7418, 0x005F_74F4, 0x005F_74F8].iter().map(|&a| d.read32(a)).collect();
        for (t, star, len, moved) in d.g1_log.iter().rev().take(24).rev() {
            eprintln!("  G1 DMA start at {t:>12}: to {star:08x} len {len:#x} moving {}", if *moved == u32::MAX { "(waits for data)".to_string() } else { format!("{moved:#x}") });
        }
        eprintln!("  G1 DMA: star {:08x} len {:08x} dir {:08x} en {:08x} st {:08x} stard {:08x} lend {:08x}", r[0], r[1], r[2], r[3], r[4], r[5], r[6]);
        eprintln!("  G2 DMA starts: {}", d.g2_log.len());
        for (t, ch, g) in d.g2_log.iter().rev().take(8).rev() {
            eprintln!("  G2 DMA {ch} at {t:>12}: stag {:08x} star {:08x} len {:08x} dir {} tsel {}", g[0], g[1], g[2], g[3], g[4]);
        }
        for (t, ch, g) in &d.g2_refused {
            eprintln!("  G2 DMA {ch} at {t:>12} NOT STARTED (trigger {}): stag {:08x} star {:08x} len {:08x} dir {}", g[4], g[0], g[1], g[2], g[3]);
        }
    }
    {
        // The chip brought to where the CPU stopped, so that the report is of the same
        // moment whatever the thread had been told last.
        let t = m.cycles;
        m.mem().dc.aica.sync(t);
        let report = m.mem().dc.aica.inspect(|c| {
            let mut s = format!("  AICA: at {} ({} samples), sound CPU {}", c.now(), c.samples(), if c.arm_held() { "held in reset" } else { "running" });
            if let Some(a) = &c.arm {
                s += &format!(", pc {:08x} cpsr {:08x} {} clocks\n    r {:08x?}", a.r[15], a.cpsr, a.cycles, &a.r[..15]);
            }
            s += &format!("\n    let out of reset at {:?}", c.arm_starts);
            for (what, (t, n)) in &c.refused {
                s += &format!("\n    NOT MODELLED: {what} ({n} times, first at {t})");
            }
            s
        });
        eprintln!("{report}");
        let d = &m.mem().dc;
        eprintln!(
            "  Holly external interrupts: ISTEXT {:08x}, masks level 2 {:08x} 4 {:08x} 6 {:08x}",
            d.intc.read(0x04),
            d.intc.read(0x14),
            d.intc.read(0x24),
            d.intc.read(0x34)
        );
    }
    if let Some(b) = &m.mem().dc.bba {
        eprintln!("  BBA: link {} frames received {} sent {} dropped {}", if b.link_up() { "up" } else { "down" }, b.received, b.sent, b.dropped);
    }
    save_flash(m.mem(), o)?;
    save_vmu(&card, &o.vmu)?;
    Ok(())
}

type Pads = [Option<accucast_core::maple::controller::Pad>; 4];

/// Controllers in the first `pads` ports and, unless `vmu` is [`Vmu::None`], a VMU in A1
/// (the card in the file if it exists, else a freshly formatted one). Returns the card and
/// each port's pad.
fn plug_maple(m: &mut Machine<System>, pads: usize, vmu: &Vmu) -> Result<(Option<accucast_core::maple::vmu::CardRef>, Pads)> {
    use accucast_core::maple::vmu::Card;
    let mut pad_of: Pads = Default::default();
    for (i, (port, pad)) in m.mem().dc.maple.ports.iter_mut().zip(pad_of.iter_mut()).take(pads).enumerate() {
        use accucast_core::maple::controller::{Controller, Firmware};
        // As the HIL console's pads: the 1999 firmware in A, the 1998 in B.
        let (c, p) = Controller::new();
        let c = if i == 1 { c.with_firmware(Firmware::V1010) } else { c };
        *port = Some(Box::new(c));
        *pad = Some(p);
    }
    if pads == 0 || *vmu == Vmu::None {
        return Ok((None, pad_of));
    }
    let card = match vmu {
        Vmu::Card(p) if p.exists() => {
            let image = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
            Card::from_image(image).with_context(|| format!("{}: a VMU image is 131072 bytes", p.display()))?
        }
        _ => Card::formatted_now(),
    };
    let (dev, handle) = accucast_core::maple::vmu::Vmu::new(card);
    m.mem().dc.maple.slots[0][0] = Some(Box::new(dev));
    Ok((Some(handle), pad_of))
}

/// Play the controller input script at `path` on the ports' pads.
fn play_input(m: &mut Machine<System>, path: &std::path::Path, pads: Pads) -> Result<Vec<(u64, PathBuf)>> {
    use accucast_core::maple::script;
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let (text, saves) = state_saves(&text, path)?;
    let events = script::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    if let Some(e) = events.iter().find(|e| pads[e.port].is_none()) {
        anyhow::bail!("{}: port {} has no controller (--pads)", path.display(), (b'A' + e.port as u8) as char);
    }
    eprintln!("controller input: {} changes from {}", events.len(), path.display());
    m.mem().dc.maple.script = Some(script::Script::new(events, pads));
    Ok(saves)
}

/// The `save` lines of an input script (`20.5 save boot.state`, `@4089750000 save
/// boot.state`: the console's state to a file at that console time, [`write_state`]),
/// taken out: the rest is the controller's.
/// A relative path is from the script's folder.
fn state_saves(text: &str, script: &std::path::Path) -> Result<(String, Vec<(u64, PathBuf)>)> {
    let (mut rest, mut saves) = (String::new(), Vec::new());
    for (i, line) in text.lines().enumerate() {
        let words: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
        if let [t, "save", file] = words[..] {
            let at = accucast_core::maple::script::time(t).map_err(|e| anyhow::anyhow!("{}:{}: {e}", script.display(), i + 1))?;
            let file = PathBuf::from(file);
            let file = if file.is_relative() { script.parent().unwrap_or(std::path::Path::new(".")).join(file) } else { file };
            saves.push((at, file));
            rest.push('\n');
        } else {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    saves.sort_by_key(|s| s.0);
    Ok((rest, saves))
}

/// Write the console's state to `path`, zstd-compressed.
fn write_state(m: &mut Machine<System>, path: &std::path::Path) -> Result<()> {
    let t0 = std::time::Instant::now();
    let raw = accucast_pvr::system::save_state(m);
    let packed = zstd::encode_all(raw.as_slice(), 3).context("compressing the state")?;
    std::fs::write(path, &packed).with_context(|| format!("writing {}", path.display()))?;
    eprintln!(
        "save state at {:.4} s ({} cycles, {} steps) to {} ({:.1} MB, {:.2} s)",
        m.cycles as f64 / accucast_core::spg::CPU_HZ as f64,
        m.cycles,
        m.steps,
        path.display(),
        packed.len() as f64 / 1e6,
        t0.elapsed().as_secs_f64()
    );
    // An input recording can come back to here.
    let now = m.cycles;
    if let Some(r) = &mut m.mem().dc.maple.record {
        r.saved(path, now);
    }
    Ok(())
}

/// Put the console in the state `path` holds ([`write_state`]).
fn read_state(m: &mut Machine<System>, path: &std::path::Path) -> Result<()> {
    let packed = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let raw = zstd::decode_all(packed.as_slice()).with_context(|| format!("{}: not a compressed save state", path.display()))?;
    accucast_pvr::system::load_state(m, &raw).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    eprintln!("loaded the state in {}: {:.4} s console ({} cycles, {} steps)", path.display(), m.cycles as f64 / accucast_core::spg::CPU_HZ as f64, m.cycles, m.steps);
    // An input recording goes back to a state saved while it ran; any other state is
    // not one its script leads to, and ends it.
    let now = m.cycles;
    let maple = &mut m.mem().dc.maple;
    let pads = maple.pads_seen();
    if maple.record.as_mut().is_some_and(|r| !r.loaded(path, now, pads)) {
        let mut r = maple.record.take().unwrap();
        r.note(&format!("ended: {} was loaded, a state not saved during this recording", path.display()));
        write_input(&mut r)?;
        eprintln!("input recording to {} ended: the state loaded was not saved during it", r.path.display());
    }
    Ok(())
}

/// The refresh timer's and the AICA's starting phases (`--refresh-phase`, `--aica-phase`),
/// for an input recording's first lines: the same for every boot of a run.
static PHASES: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();

/// `s` as one word of a shell command.
/// The words of a command line written with [`shell_word`]: split at spaces, `'...'` kept
/// whole, a backslash taking the next character as it is.
fn shell_split(line: &str) -> Result<Vec<String>> {
    let (mut words, mut word, mut quoted) = (Vec::new(), None::<String>, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if !quoted => word.get_or_insert_default().push(chars.next().context("a backslash ends the line")?),
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    anyhow::ensure!(!quoted, "a quote is not closed");
    words.extend(word);
    Ok(words)
}

/// What an input recording was made on, to play it: the settings in the `accucast boot`
/// line of its header ([`record_input_to`] wrote it), on the core `core`, with the script,
/// the state it starts from and the phases as [`Options::replay`]. The script is the file
/// at `path`, wherever the header says it was; the state and the VMU's card are looked for
/// beside it when they are not where the header says (the recording's files moved together).
pub(crate) fn replay_of(path: &std::path::Path, core: &str) -> Result<Options> {
    use clap::Parser;
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let line = text
        .lines()
        .take_while(|l| l.starts_with('#'))
        .find_map(|l| l.trim_start_matches('#').trim().strip_prefix("accucast boot "))
        .with_context(|| format!("{}: no `accucast boot ...` line in its first lines says what it was recorded on (a recording by accucast has one; a script written by hand plays with `boot --input`)", path.display()))?;
    let mut words = shell_split(line).with_context(|| format!("{}: its `accucast boot` line", path.display()))?;
    // How long is not the recording's to say (`S` stands there).
    if let Some(i) = words.iter().position(|w| w == "--seconds") {
        words.drain(i..(i + 2).min(words.len()));
    }
    let cli = Cli::try_parse_from(["accucast", "boot"].into_iter().map(String::from).chain(words)).map_err(|e| anyhow::anyhow!("{}: its `accucast boot` line: {}", path.display(), e.render()))?;
    let (mut o, dev, _) = boot_flags(cli.cmd.context("no subcommand")?, core.into())?;
    anyhow::ensure!(dev.input.is_some(), "{}: its `accucast boot` line has no --input", path.display());
    // A file that is not where the header says, beside the script under its own name.
    let beside = |p: PathBuf| match (p.exists(), p.file_name().map(|n| path.with_file_name(n))) {
        (false, Some(b)) if b.exists() => b,
        _ => p,
    };
    if let Vmu::Card(p) = o.vmu {
        o.vmu = Vmu::Card(beside(p));
    }
    o.replay = Some(options::Replay { input: path.to_path_buf(), state: dev.load_state.map(beside), phases: dev.phases });
    Ok(o)
}

/// Where an input recording stopped, in console seconds: its last `stopped at` line
/// ([`stop_input`] wrote it).
fn recording_end(path: &std::path::Path) -> Option<f64> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|l| l.strip_prefix("# stopped at @")?.split_once("--seconds ")?.1.split_whitespace().next()?.parse().ok())
}

fn shell_word(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:,@%".contains(c);
    if !s.is_empty() && s.chars().all(plain) { s.to_string() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// Start writing the controllers' input to `path` as an `--input` script
/// (`accucast_core::maple::script::Recorder`), each change at the cycle of the Maple
/// transfer that first read it. Its first lines say how to play it back: the flags of
/// this boot (`o`) that the console's run depends on. From power-on that is the clock's
/// reading and, with a VMU, its card as it is now, copied beside the script (`.vmu`);
/// later, the console's state now, written beside it (`.state`). A recording under way
/// is ended first. What was started, in a line.
pub(crate) fn record_input_to(m: &mut Machine<System>, path: &std::path::Path, o: &Options) -> Result<String> {
    use accucast_core::maple::script::Recorder;
    if let Some(note) = stop_input(m) {
        eprintln!("{note}");
    }
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("making {}", d.display()))?;
    }
    let abs = |p: &std::path::Path| shell_word(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()).display().to_string());
    let now = m.cycles;
    let hz = accucast_core::spg::CPU_HZ as f64;
    let mut flags = format!("--bios {} --flash {}", abs(&o.bios), abs(&o.flash));
    if let Some(d) = &o.disc {
        flags += &format!(" --disc {}", abs(d));
    }
    flags += &format!(" --drive {} --pads {}", o.drive, o.pads);
    if o.net.is_none() {
        flags += " --no-bba";
    }
    let vmu = o.pads > 0 && o.vmu != Vmu::None;
    let state = path.with_extension("state");
    let mut header = String::from("Controller input recorded by accucast: each change at the SH-4 cycle (@cycles, from\npower-on) of the Maple transfer that first read it.\n");
    if now == 0 {
        let d = &mut m.mem().dc;
        flags += &format!(" --clock {}", (d.rtc.count(0) as u64).wrapping_sub(accucast_core::rtc::UNIX_DELTA) & 0xFFFF_FFFF);
        let (refresh, aica) = PHASES.get().copied().unwrap_or_default();
        if refresh != 0 {
            flags += &format!(" --refresh-phase {refresh}");
        }
        if aica != 0 {
            flags += &format!(" --aica-phase {aica}");
        }
        header += "Recorded from power-on.";
        if vmu {
            // The card as the console found it: the run's own file is written back when
            // the game saves.
            let card: Option<accucast_core::maple::vmu::Card> = d.maple.slots[0][0].as_deref().and_then(|v| accucast_core::state::from_bytes(&v.save()).ok());
            let copy = path.with_extension("vmu");
            if let Some(c) = card {
                std::fs::write(&copy, &c.flash).with_context(|| format!("writing {}", copy.display()))?;
            }
            flags += &format!(" --vmu {}", abs(&copy));
            header += &format!(" The VMU's card as it was then is in {}; a replay in\nwhich the game saves writes that file, so play back from a copy of it.", copy.display());
        }
        header.push('\n');
    } else {
        if vmu {
            flags += " --vmu-blank";
        }
        flags += &format!(" --load-state {}", abs(&state));
        header += &format!("Recorded from @{now} ({:.4} s): the console's state then is in {}.\n", now as f64 / hz, state.display());
    }
    header += &format!("To play it back: `accucast play` and this file, or \"Play input recording\" in the window's\nConsole menu. Both boot what this line says, which plays it too (the last line here\nsays how long it ran):\n  accucast boot {flags} --input {} --seconds S\n", abs(path));
    let pads = m.mem().dc.maple.pads_seen();
    m.mem().dc.maple.record = Some(Recorder::new(path.to_path_buf(), &header, pads));
    // (With the recorder there, so that loading this state takes the recording back to
    // its start.)
    let started = if now == 0 { flush_input(m) } else { write_state(m, &state).and_then(|()| flush_input(m)) };
    if let Err(e) = started {
        m.mem().dc.maple.record = None;
        return Err(e);
    }
    Ok(format!("recording controller input to {}{}", path.display(), if now == 0 { " from power-on".to_string() } else { format!(" from {:.4} s (the state then: {})", now as f64 / hz, state.display()) }))
}

/// Write what an input recording has that its file does not.
fn write_input(r: &mut accucast_core::maple::script::Recorder) -> Result<()> {
    use accucast_core::maple::script::Output;
    use std::io::Write;
    match r.take_output() {
        None => Ok(()),
        Some(Output::Replace(text)) => std::fs::write(&r.path, text),
        Some(Output::Append(text)) => std::fs::OpenOptions::new().append(true).open(&r.path).and_then(|mut f| f.write_all(text.as_bytes())),
    }
    .with_context(|| format!("writing {}", r.path.display()))
}

/// Bring the file of the input recording under way (if there is one) up to date.
pub(crate) fn flush_input(m: &mut Machine<System>) -> Result<()> {
    match &mut m.mem().dc.maple.record {
        Some(r) => write_input(r),
        None => Ok(()),
    }
}

/// End the input recording under way: its file is finished with a line saying where it
/// stopped. What was written, in a line; `None` if nothing was being recorded.
pub(crate) fn stop_input(m: &mut Machine<System>) -> Option<String> {
    let now = m.cycles;
    let mut r = m.mem().dc.maple.record.take()?;
    let secs = now as f64 / accucast_core::spg::CPU_HZ as f64;
    r.note(&format!("stopped at @{now}: --seconds {:.4} runs to here", (secs * 1e4).ceil() / 1e4));
    Some(match write_input(&mut r) {
        Ok(()) => format!("controller input: {} changes recorded to {} ({secs:.4} s console)", r.events().len(), r.path.display()),
        Err(e) => format!("controller input: {e:#}"),
    })
}

/// Write the VMU's card back to its file if the program changed it.
fn save_vmu(card: &Option<accucast_core::maple::vmu::CardRef>, vmu: &Vmu) -> Result<()> {
    if let (Some(card), Vmu::Card(p)) = (card, vmu) {
        let c = card.borrow();
        if c.dirty || !p.exists() {
            std::fs::write(p, &c.flash).with_context(|| format!("writing {}", p.display()))?;
            eprintln!("VMU card saved to {}", p.display());
        }
    }
    Ok(())
}

fn name(elf: &Elf, pc: u32) -> String {
    match elf.symbolize(pc) {
        Some((s, off)) => format!("{pc:08x} {}+{off:#x}", s.name),
        None => format!("{pc:08x}"),
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    core: &str,
    path: &PathBuf,
    bios: &PathBuf,
    rom_boot: bool,
    (disc, profile): (&std::path::Path, accucast_core::gdrom::Profile),
    flash: &PathBuf,
    pc_root: Option<PathBuf>,
    max_steps: u64,
    trace: usize,
    pads: usize,
    vmu: Vmu,
    block_stats: bool,
    record: Option<(PathBuf, u64)>,
    snapshot: Option<PathBuf>,
    gdb: Option<(u16, u64)>,
    audio: Option<PathBuf>,
    dump_ram: Option<PathBuf>,
    input: Option<PathBuf>,
) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let elf = Elf::parse(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    let image = read_bios(bios)?;
    let mut m = new_machine(core)?;
    if m.fast.is_some() && (trace > 0 || record.is_some()) {
        // Both watch every step, which only the reference core hands out.
        eprintln!("--trace and --record watch every step: running on the reference core");
        m.fast = None;
    }
    m.mem().dc.load_rom(&image);
    let (card, pad_of) = plug_maple(&mut m, pads, &vmu)?;
    if let Some(p) = &input {
        if !play_input(&mut m, p, pad_of)?.is_empty() {
            anyhow::bail!("{}: save lines are for `boot`", p.display());
        }
    }
    m.dcload.root = pc_root;
    m.dcload.echo = true;
    if rom_boot {
        m.mem().dc.gdrom = drive(disc, profile)?;
        m.mem().dc.load_flash(&read_flash(flash)?);
        // The boot ROM runs from reset until it looks for a disc; then the program starts
        // as dcload-ip would start it, with the ROM's own syscalls in RAM.
        let t_rom = std::time::Instant::now();
        match m.boot_rom(ROM_STEPS) {
            Stop::GdromCall => {}
            s => anyhow::bail!("the boot ROM stopped before it looked for a disc: {s:x?} at {:08x} after {} steps", m.cpu.pc, m.steps),
        }
        eprintln!("boot ROM: {} steps, {} cycles to its first GD-ROM call ({:.1} s)", m.steps, m.cycles, t_rom.elapsed().as_secs_f64());
        m.steps = 0;
        m.start_dcload(&elf);
    } else {
        m.boot_dcload(&elf);
    }
    if block_stats {
        m.pipe.track_blocks();
    }

    let mut exceptions = Vec::new();
    // The last `trace` PCs, in a ring: `at` is the oldest once it has gone round.
    let mut ring = vec![0u32; trace];
    let (mut at, mut wrapped) = (0, false);
    let t0 = std::time::Instant::now();
    // An exception or interrupt a step took: the CPU at its vector with SR.BL set.
    let note = |c: &accucast_core::sh4::Cpu, steps: u64, exceptions: &mut Vec<_>| {
        let vec = c.pc.wrapping_sub(c.vbr);
        if c.sr & accucast_core::sh4::sr::BL != 0 && matches!(vec, 0x100 | 0x400 | 0x600) && exceptions.len() < 64 {
            exceptions.push((steps, vec, c.expevt, c.intevt, c.spc, c.tea));
        }
    };
    // Before each step: the trace, and what the step before took.
    let mut first = true;
    // Runs of consecutive instruction addresses: (first pc, count). With a start step, the
    // program runs there first (the same state `--max-steps` that many would stop in, for
    // `--snapshot`), then records, with every load from outside RAM logged.
    let mut max_steps = max_steps;
    // The clock at the start of the recording: interrupt times are written from it (a
    // replay's clock starts at 0 there).
    let mut irq_base = 0;
    if let Some((_, from)) = &record {
        if *from > 0 {
            m.run_with(*from, |_, _| {});
            max_steps = max_steps.saturating_sub(*from);
        }
        m.bus.io_log = Some(Vec::new());
        m.irq_log = Some(Vec::new());
        irq_base = m.cycles;
    }
    let rec_from = if record.is_some() { 0 } else { u64::MAX };
    let mut runs: Vec<(u32, u32)> = Vec::new();
    // The PC the last step started at and the instruction count then: it ran an
    // instruction there if the count has moved.
    let mut pending: Option<(u32, u64, u32)> = None;
    // R15 at the start of each run, for checking a replay against the run.
    let mut run_r15: Vec<u32> = Vec::new();
    let observe = |c: &accucast_core::sh4::Cpu, steps: u64| {
        if steps >= rec_from {
            if let Some((at, n0, r15)) = pending.take()
                && c.insns > n0
            {
                // A delayed branch runs its slot in the same step.
                let k = (c.insns - n0) as u32;
                match runs.last_mut() {
                    Some((pc, n)) if pc.wrapping_add(2 * *n) == at => *n += k,
                    _ => {
                        runs.push((at, k));
                        run_r15.push(r15);
                    }
                }
            }
            pending = Some((c.pc, c.insns, c.r[15]));
        }
        if !first {
            note(c, steps, &mut exceptions);
        }
        first = false;
        if trace > 0 {
            ring[at] = c.pc;
            at += 1;
            if at == trace {
                (at, wrapped) = (0, true);
            }
        }
    };
    if audio.is_some() {
        m.mem().dc.aica.record_audio();
    }
    let stop = run_under_gdb(&mut m, gdb, max_steps, observe)?;
    if let Some(p) = &audio {
        let t = m.cycles;
        let samples = m.mem().dc.aica.take_audio(t);
        write_wav(p, &samples)?;
        eprintln!("audio: {} samples ({:.2} s) to {}", samples.len(), samples.len() as f64 / 44100.0, p.display());
    }
    if let Some(p) = &dump_ram {
        write_ram(&mut m, p)?;
    }
    let last: Vec<u32> = if wrapped { ring[at..].iter().chain(&ring[..at]).copied().collect() } else { ring[..at].to_vec() };
    if stop == Stop::Limit {
        note(&m.cpu, m.steps, &mut exceptions);
    }
    let secs = t0.elapsed().as_secs_f64();
    if let Some(path) = &snapshot {
        use accucast_core::sh4::Bus;
        let c = &m.cpu;
        let mut out: Vec<u8> = Vec::new();
        let words: Vec<u32> = c.r.iter().chain(&c.r_bank).copied()
            .chain([c.pc, c.pr, c.gbr, c.vbr, c.ssr, c.spc, c.sgr, c.dbr, c.mach, c.macl, c.sr, c.fpscr, c.fpul])
            .chain(c.fp.iter().flatten().copied())
            .collect();
        for w in words {
            out.extend(w.to_le_bytes());
        }
        for i in (0..0x100_0000u32).step_by(4) {
            out.extend(m.bus.read32(0x8C00_0000 + i).to_le_bytes());
        }
        // Then QACR0 and QACR1: where the store queues send their data.
        for a in [0xFF00_0038u32, 0xFF00_003C] {
            out.extend(m.bus.read32(a).to_le_bytes());
        }
        std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
        eprintln!("snapshot at step {} written", m.steps);
    }
    if let Some((path, _)) = &record {
        use accucast_core::sh4::Bus;
        let mut code = std::collections::BTreeMap::new();
        for &(pc, n) in &runs {
            for i in 0..n {
                let a = pc.wrapping_add(2 * i);
                code.entry(a).or_insert_with(|| m.bus.read16(a));
            }
        }
        let mut out = Vec::new();
        out.extend((code.len() as u32).to_le_bytes());
        for (a, w) in &code {
            out.extend(a.to_le_bytes());
            out.extend(w.to_le_bytes());
        }
        out.extend((runs.len() as u32).to_le_bytes());
        for (pc, n) in &runs {
            out.extend(pc.to_le_bytes());
            out.extend(n.to_le_bytes());
        }
        std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
        let io = m.bus.io_log.take().unwrap_or_default();
        let bytes: Vec<u8> = io.iter().flat_map(|(a, v)| a.to_le_bytes().into_iter().chain(v.to_le_bytes())).collect();
        let r15: Vec<u8> = run_r15.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(path.with_extension("r15"), r15)?;
        // When each interrupt taken was first found pending (`Machine::irq_log`), from the
        // start of the recording.
        let irq: Vec<u8> = m.irq_log.take().unwrap_or_default().iter().flat_map(|&(t, spc)| (t - irq_base).to_le_bytes().into_iter().chain((spc as u64).to_le_bytes())).collect();
        std::fs::write(path.with_extension("irq"), irq)?;
        let iop = path.with_extension("io");
        std::fs::write(&iop, bytes).with_context(|| format!("writing {}", iop.display()))?;
        eprintln!("{} loads from outside RAM logged to {}", io.len(), iop.display());
        eprintln!("recorded {} runs, {} instructions, {} distinct addresses",
            runs.len(), runs.iter().map(|r| r.1 as u64).sum::<u64>(), code.len());
    }
    save_vmu(&card, &vmu)?;

    eprintln!("\n--- stopped: {stop:x?} after {} steps, {} instructions ({:.1} MIPS)",
        m.steps, m.cpu.insns, m.cpu.insns as f64 / secs / 1e6);
    if let Some(b) = m.pipe.block_stats() {
        let awake = b.total - b.idle;
        let pct = |n: u64| 100.0 * n as f64 / awake as f64;
        let carried = awake as i64 - (b.fixed + b.held + b.starved + b.entry) as i64;
        eprintln!("{} blocks of {:.2} instructions; {} cycles awake, {} asleep",
            b.blocks, b.instructions as f64 / b.blocks.max(1) as f64, awake, b.idle);
        eprintln!("  the blocks from an empty pipeline {:>13} {:6.2}%", b.fixed, pct(b.fixed));
        eprintln!("  bus holds                         {:>13} {:6.2}%  (instruction-cache misses {:.2}%)",
            b.held, pct(b.held), pct(b.fetch));
        eprintln!("  code with no cache                {:>13} {:6.2}%", b.starved, pct(b.starved));
        eprintln!("  exception and interrupt entry     {:>13} {:6.2}%", b.entry, pct(b.entry));
        eprintln!("  carried from block to block       {:>13} {:6.2}%", carried, 100.0 * carried as f64 / awake as f64);
        eprintln!("  of {} blocks with nothing else in them, {} ({:.2}%) took other than their own cycles: {} more, {} fewer",
            b.compared, b.differ, 100.0 * b.differ as f64 / b.compared.max(1) as f64, b.more, b.fewer);
    }
    eprintln!("ccr {:08x} cache {:?}", m.bus.ccr(), m.bus.stats);
    eprintln!("pc {}  pr {}", name(&elf, m.cpu.pc), name(&elf, m.cpu.pr));
    eprintln!("sr {:08x} vbr {:08x} r15 {:08x} sleeping {}", m.cpu.sr, m.cpu.vbr, m.cpu.r[15], m.cpu.sleeping);
    if !last.is_empty() {
        eprintln!("last {} pcs:", last.len());
        for pc in &last {
            eprintln!("  {}", name(&elf, *pc));
        }
    }
    if !exceptions.is_empty() {
        eprintln!("exceptions and interrupts (first {}):", exceptions.len());
        for (step, vec, expevt, intevt, spc, tea) in &exceptions {
            let code = if *vec == 0x600 { format!("intevt {intevt:03x}") } else { format!("expevt {expevt:03x}") };
            eprintln!("  step {step:>10} vbr+{vec:03x} {code} tea {tea:08x} spc {}", name(&elf, *spc));
        }
    }
    let touched = &m.bus.mem.touched;
    if !touched.is_empty() {
        eprintln!("on-chip registers without behaviour ({}):", touched.len());
        for (a, t) in touched {
            eprintln!("  {a:08x} reads {:>8} writes {:>6} last {:08x}", t.reads, t.writes, t.last_write);
        }
    }
    let un = &m.mem().dc.unmapped;
    if !un.is_empty() {
        eprintln!("unmapped accesses (first {}):", un.len());
        for (a, k) in un {
            eprintln!("  {a:08x} {k:?}");
        }
    }
    Ok(())
}

/// 16-bit stereo samples at 44100 Hz as a WAV file.
/// System RAM (16 MB, as the CPU sees it, through its caches) to a file.
fn write_ram(m: &mut Machine<System>, p: &std::path::Path) -> Result<()> {
    use accucast_core::sh4::Bus;
    let mut out = Vec::with_capacity(16 << 20);
    for i in (0..0x100_0000u32).step_by(4) {
        out.extend(m.bus.read32(0x8C00_0000 + i).to_le_bytes());
    }
    std::fs::write(p, out).with_context(|| format!("writing {}", p.display()))
}

fn write_wav(path: &std::path::Path, samples: &[[i16; 2]]) -> Result<()> {
    let data = samples.len() as u32 * 4;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend(b"RIFF");
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(44100u32.to_le_bytes());
    out.extend((44100u32 * 4).to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    for s in samples {
        out.extend(s[0].to_le_bytes());
        out.extend(s[1].to_le_bytes());
    }
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))
}


/// Where the host's time has gone so far (for measuring the emulator): the wall clock,
/// the renderer, the CPU's side waiting on the AICA's thread, that thread's own work, and
/// how the machine's loop ran.
#[derive(Clone, Copy, Default)]
struct HostUse {
    wall: f64,
    cycles: u64,
    insns: u64,
    render: accucast_pvr::worker::Time,
    renders: u32,
    aica: accucast_core::aica::HostTime,
    quiet_runs: u64,
    single_steps: u64,
    /// FPSCR as the report is made (the FPU's mode says which of the core's paths a game
    /// takes).
    fpscr: u32,
    /// What the GD-ROM drive has done.
    drive: accucast_core::gdrom::DriveStats,
    /// The fast core's blocks decoded and compiled.
    decoded: u64,
    compiled: u64,
}

impl HostUse {
    fn now(m: &mut Machine<System>, t0: std::time::Instant) -> Self {
        let (cycles, insns, quiet_runs, single_steps, fpscr) = (m.cycles, m.cpu.insns, m.quiet_runs, m.single_steps, m.cpu.fpscr);
        let (decoded, compiled) = m.fast.as_ref().map_or((0, 0), |f| (f.stats.decoded, f.stats.compiled));
        let sys = m.mem();
        HostUse { wall: t0.elapsed().as_secs_f64(), cycles, insns, render: sys.render_time(), renders: sys.renders, aica: sys.dc.aica.host_time(), quiet_runs, single_steps, fpscr, drive: sys.dc.gdrom.stats, decoded, compiled }
    }

    /// One line (two with sound) on the time since `last`.
    fn report(&self, last: &HostUse) {
        let s = |ns: u64, was: u64| (ns - was) as f64 / 1e9;
        let wall = self.wall - last.wall;
        let cycles = (self.cycles - last.cycles) as f64;
        let (r, l) = (&self.render, &last.render);
        let d = |a: std::time::Duration, b: std::time::Duration| (a - b).as_secs_f64();
        let (snap, wait) = (d(r.snapshot, l.snapshot), d(r.wait, l.wait));
        let (a, b) = (&self.aica, &last.aica);
        let (sync, reply) = (s(a.sync_ns, b.sync_ns), s(a.reply_ns, b.reply_ns));
        let rest = wall - snap - wait - sync - reply;
        eprintln!(
            "    {wall:8.3} s host for {:5.2} s console ({:4.1}x): render {:7.3} s ({} frames: copies {:.3}, waits {:.3} for {}; its thread {:.3} s: prep {:.3} upload {:.3} gpu {:.3} readback {:.3}), AICA waits {:7.3} s (sync {:.3} s in {} of {}, replies {:.3} s in {}), the rest {:7.3} s = {:.2} ns/cycle; {} quiet runs of {:.0} cycles, {} single steps, {:.2} cycles/instruction, FPSCR {:08x}; drive {} commands ({} reads of {} sectors), busy {:.0}%, {} register and {} data reads; {} blocks decoded, {} compiled",
            cycles / accucast_core::spg::CPU_HZ as f64,
            wall * accucast_core::spg::CPU_HZ as f64 / cycles.max(1.0),
            snap + wait,
            self.renders - last.renders,
            snap,
            wait,
            r.waits - l.waits,
            d(r.busy, l.busy),
            d(r.prep, l.prep),
            d(r.upload, l.upload),
            d(r.gpu, l.gpu),
            d(r.readback, l.readback),
            sync + reply,
            sync,
            a.sync_waits - b.sync_waits,
            a.syncs - b.syncs,
            reply,
            a.replies - b.replies,
            rest,
            rest * 1e9 / cycles.max(1.0),
            self.quiet_runs - last.quiet_runs,
            cycles / (self.quiet_runs - last.quiet_runs).max(1) as f64,
            self.single_steps - last.single_steps,
            cycles / (self.insns - last.insns).max(1) as f64,
            self.fpscr,
            self.drive.commands - last.drive.commands,
            self.drive.reads - last.drive.reads,
            self.drive.sectors - last.drive.sectors,
            (self.drive.busy - last.drive.busy) as f64 * 100.0 / cycles.max(1.0),
            self.drive.reg_reads - last.drive.reg_reads,
            self.drive.data_reads - last.drive.data_reads,
            self.decoded - last.decoded,
            self.compiled - last.compiled,
        );
        eprintln!("    AICA thread: {:5.1} s busy on {} messages ({:.0}% of the wall clock)", s(a.busy_ns, b.busy_ns), a.msgs - b.msgs, 100.0 * s(a.busy_ns, b.busy_ns) / wall.max(1e-9));
    }
}

/// Launched from Finder there is no `DYLD_FALLBACK_LIBRARY_PATH`: point SDL at Homebrew's
/// libvulkan and the loader at MoltenVK, unless already set. Runs before any thread starts.
#[cfg(target_os = "macos")]
fn macos_vulkan_env() {
    use accucast_pvr::{MACOS_MOLTENVK_ICD, MACOS_VULKAN};
    use std::{env, path::Path};
    let dyld = env::var_os("DYLD_FALLBACK_LIBRARY_PATH").is_some() || env::var_os("DYLD_LIBRARY_PATH").is_some();
    if !dyld && env::var_os("SDL_VULKAN_LIBRARY").is_none() && Path::new(MACOS_VULKAN).exists() {
        unsafe { env::set_var("SDL_VULKAN_LIBRARY", MACOS_VULKAN) };
    }
    if env::var_os("VK_DRIVER_FILES").is_none() && env::var_os("VK_ICD_FILENAMES").is_none() && Path::new(MACOS_MOLTENVK_ICD).exists() {
        unsafe { env::set_var("VK_DRIVER_FILES", MACOS_MOLTENVK_ICD) };
    }
}

/// Write the console's flash back to its file if asked and the console changed it.
fn save_flash(m: &mut System, o: &Options) -> Result<()> {
    let dc = &mut m.dc;
    if o.save_flash && dc.flash_chip.dirty {
        std::fs::write(&o.flash, &dc.flash).with_context(|| format!("writing {}", o.flash.display()))?;
        dc.flash_chip.dirty = false;
        eprintln!("flash saved to {}", o.flash.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_splits_into_the_words_it_was_written_from() {
        let words = ["/d/bios/dc_boot.bin", "/discs/Dead or Alive 2 (USA)/it's.gdi", "", "a\\b", "--pads"];
        let line = words.iter().map(|w| shell_word(w)).collect::<Vec<_>>().join(" ");
        assert_eq!(shell_split(&line).unwrap(), words);
        assert_eq!(shell_split("  a\\ b   'c d'e ").unwrap(), ["a b", "c de"]);
        assert!(shell_split("'open").is_err());
    }

    /// A recording's header is all it takes to play it: the settings, the script itself
    /// and where it starts.
    #[test]
    fn a_recording_says_what_to_boot() {
        let dir = std::env::temp_dir().join(format!("accucast-replay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("run 1.input");
        // Recorded elsewhere: the state is beside the script now, the card where it was.
        std::fs::write(dir.join("run 1.state"), b"").unwrap();
        let text = "# Controller input recorded by accucast.\n\
            #   accucast boot --bios /b/dc_boot.bin --flash /b/dc_flash.bin --disc '/discs/It'\\''s a game.gdi' --drive katana --pads 2 --no-bba --clock 1795737600 --refresh-phase 7 --vmu /old/card.vmu --load-state '/old/run 1.state' --input '/old/run 1.input' --seconds S\n\
            @3591699251 press START\n\
            # stopped at @4795023918: --seconds 24.0353 runs to here\n";
        std::fs::write(&script, text).unwrap();
        let o = replay_of(&script, "block").unwrap();
        assert_eq!(o.disc.as_deref(), Some(std::path::Path::new("/discs/It's a game.gdi")));
        assert_eq!((o.drive.as_str(), o.core.as_str(), o.pads, o.net, o.clock), ("katana", "block", 2, None, Some(1795737600)));
        assert_eq!(o.vmu, Vmu::Card("/old/card.vmu".into()));
        assert_eq!(o.replay, Some(options::Replay { input: script.clone(), state: Some(dir.join("run 1.state")), phases: (7, 0) }));
        assert_eq!(recording_end(&script), Some(24.0353));
        // A script written by hand says nothing of the kind.
        std::fs::write(&script, "1 press A\n").unwrap();
        assert!(replay_of(&script, "block").is_err());
        assert_eq!(recording_end(&script), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
