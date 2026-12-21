use anyhow::{Context, Result};
use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

// (First: its `say!` is for every module after it.)
#[macro_use]
mod log;
// (And its `tr!`.)
#[macro_use]
mod text;
mod boot;
mod cli;
mod console;
mod encoders;
mod gdb;
mod gui;
mod interrupt;
mod live;
mod net;
mod options;
mod perf;
mod present;
mod recording;
mod regs;
mod run;
mod settings;
mod video;
mod vmu;

// The windows' wording, built in from `locales/` (see `text.rs`).
rust_i18n::i18n!("locales", fallback = "en-US");

use boot::boot;
use cli::{Cli, Cmd, Dev, boot_flags};
use options::Options;
use recording::{recording_end, replay_of};

fn main() -> Result<ExitCode> {
    #[cfg(target_os = "macos")]
    macos_vulkan_env();
    let mut cli = Cli::parse();
    let core = cli.core();
    let settings_path = cli.settings_path();
    let keep = settings::Store(settings_path.clone());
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
        gui::run(screen, None, defaults, keep, move |o: &Options, live| boot(o, &dev, Some(live)).map(drop))?;
        return Ok(ExitCode::SUCCESS);
    };
    // The console in the window, or with none (`--cli`, nowhere to open one, or under the
    // debugger, which stops and steps the run): in real time or as fast as the host goes.
    // What the process is to exit with: with the window, always success.
    let launch = |o: Options, dev: Dev, realtime: bool| -> Result<ExitCode> {
        let screen = screen(cli.cli || dev.gdb.is_some()).map_err(|why| {
            if let Some(w) = why {
                say!("no window ({w}): running without one, as with --cli");
            }
        });
        if let Ok(screen) = screen {
            let defaults = cli.window_defaults(settings_path.as_deref());
            gui::run(screen, Some(o), defaults, keep.clone(), move |o: &Options, live| boot(o, &dev, Some(live)).map(drop))?;
            return Ok(ExitCode::SUCCESS);
        }
        // (A run to a number of steps, or under the debugger, is not looked in on.)
        if dev.gdb.is_none() && (dev.max_steps.is_none() || dev.seconds.is_some() || realtime) {
            interrupt::watch();
        }
        if realtime {
            let (mut live, _commands) = live::Live::new();
            live.report = true;
            boot(&o, &dev, Some(live))
        } else {
            boot(&o, &dev, None)
        }
        .map(ExitCode::from)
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
        Cmd::Run(a) => run::run(&core, a)?,
        Cmd::Boot(a) => {
            let (o, dev, realtime) = boot_flags(a, core)?;
            return launch(o, dev, realtime);
        }
        Cmd::Play { script, seconds } => {
            let o = replay_of(&script, &core)?;
            let dev = Dev { seconds: seconds.or_else(|| recording_end(&script)), ..Dev::window() };
            return launch(o, dev, false);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The window to run in, open; or why the run is without one: asked for (`cli`: `None`), or
/// there is nowhere to open a window (what failed).
fn screen(cli: bool) -> Result<gui::Screen, Option<String>> {
    if cli {
        return Err(None);
    }
    gui::Screen::open().map_err(|e| Some(format!("{e:#}")))
}

/// `vk-probe`: each Vulkan device, and whether it meets the renderer's baseline.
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
