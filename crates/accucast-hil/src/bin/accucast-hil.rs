use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use accucast_hil::dctool::DcTool;
use accucast_hil::fb::{FbLayout, write_png};
use accucast_hil::{Fixture, FixtureMeta, diff};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Parser)]
#[command(about = "Dreamcast hardware-in-the-loop harness")]
struct Cli {
    /// The Dreamcast's IP address (else $DC_IP; one of the two is required)
    #[arg(long, global = true)]
    ip: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Restart dcload-ip (clears a hung program's "running" state).
    Reset,
    /// Upload and run an ELF via dc-tool-ip.
    Run {
        elf: PathBuf,
        #[arg(long, default_value_t = 120)]
        timeout: u64,
    },
    /// Build a KOS test in hil/tests/<name>, run it on hardware and import
    /// its dumps into fixtures/<name>.
    Capture {
        name: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Run each scene of a multi-scene test as its own upload, so a crash
        /// or hang only loses that scene.
        #[arg(long)]
        each: bool,
        /// Comma-separated scene names to run (implies --each).
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Per-scene timeout in seconds for --each.
        #[arg(long, default_value_t = 90)]
        scene_timeout: u64,
        /// Extra attempts for a scene that times out (dcload over UDP drops
        /// the occasional console/file packet, which hangs the target).
        #[arg(long, default_value_t = 2)]
        retries: u32,
        /// Keep the run as another sample of each existing fixture (repeat_<k>.rgba.zst,
        /// the console's run-to-run variation) instead of replacing the fixture.
        #[arg(long)]
        repeat: bool,
        /// Reboot dcload before each scene (when every first upload of a run fails
        /// until a reset).
        #[arg(long)]
        reset_each: bool,
    },
    /// Store scenes already captured in hil/out/<name> (a `capture --repeat` run's
    /// dumps) as repeats of their fixtures.
    AddRepeats {
        name: String,
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
    },
    /// Compress a raw capture directory into a fixture.
    Import {
        raw_dir: PathBuf,
        fixture_dir: PathBuf,
        #[arg(long, default_value = "")]
        description: String,
    },
    /// Decode a fixture's render target to PNG.
    FbPng {
        fixture: PathBuf,
        #[arg(long, default_value = "post")]
        which: String,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Render fixtures with the Vulkan renderer (accucast-pvr) and compare against
    /// hardware. Writes <out>/<name>.{vk,hw,diff}.png. With no fixtures, renders all
    /// of them. `ACCUCAST_VK_DEVICE=llvmpipe` renders on the CPU's Vulkan.
    Render {
        fixtures: Vec<PathBuf>,
        #[arg(short, long, default_value = "hil/out/render")]
        out: PathBuf,
        /// Skip writing the vk/hw/diff PNGs (score only).
        #[arg(long)]
        no_png: bool,
        /// Also print each render's work and times: polygons, list entries, chains,
        /// what went to software doubles, and the CPU's preparation, the GPU's time
        /// and busy time, the upload and the readback.
        #[arg(long)]
        stats: bool,
        /// Render each fixture this many times back to back (the GPU's clock ramps
        /// up under steady load) and report the fastest of each time.
        #[arg(long, default_value_t = 1)]
        repeat: usize,
    },
    /// Compare an 8 MB VRAM image (64-bit layout) against a fixture's vram_post.
    Diff {
        fixture: PathBuf,
        actual_vram: PathBuf,
        /// Write a visual diff PNG.
        #[arg(long)]
        png: Option<PathBuf>,
    },
}

enum RenderResult {
    /// The renderer refused the fixture.
    Error(String),
    Scored { line: String, identical: bool, within: bool, repeated: bool, time: Option<TimeScore> },
}

/// The render-time model against the console for one fixture (display off).
#[derive(Clone, Copy)]
struct TimeScore {
    model: u64,
    lo: u64,
    hi: u64,
}

impl TimeScore {
    /// How far the model is outside the console's range, as a fraction of it (0 inside).
    fn err(&self) -> f64 {
        let m = self.model as f64;
        if m < self.lo as f64 {
            m / self.lo as f64 - 1.0
        } else if m > self.hi as f64 {
            m / self.hi as f64 - 1.0
        } else {
            0.0
        }
    }
}

/// The console's render times by scene, display off (TSP done, CPU cycles), from
/// `hil/hw/pvr_render_times_*.txt` (`hil/tools/render_times.sh`): the lowest and the
/// highest over every run.
fn console_render_times() -> std::collections::HashMap<String, (u64, u64)> {
    let mut m: std::collections::HashMap<String, (u64, u64)> = Default::default();
    let Ok(rd) = std::fs::read_dir(repo_root().join("hil/hw")) else { return m };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("pvr_render_times_") && name.ends_with(".txt")) {
            continue;
        }
        for l in std::fs::read_to_string(e.path()).unwrap_or_default().lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 9 || f[0] != "HIL:" || f[1] != "render" || f[7] != "disp=0" {
                continue;
            }
            let Some(t) = f[6].strip_prefix("tsp=").and_then(|v| v.parse::<u64>().ok()) else { continue };
            if t == 0 {
                continue;
            }
            let r = m.entry(f[2].to_string()).or_insert((t, t));
            r.0 = r.0.min(t);
            r.1 = r.1.max(t);
        }
    }
    m
}

/// Render one fixture with the Vulkan renderer, compare it against hardware and
/// optionally write <out>/<name>.{vk,hw,diff}.png.
fn render_one(
    r: &accucast_pvr::render::Renderer,
    dir: &Path,
    out: &Path,
    png: bool,
    stats: bool,
    repeat: usize,
    times: &std::collections::HashMap<String, (u64, u64)>,
) -> Result<RenderResult> {
    let fx = Fixture::load(dir)?;
    let name = &fx.meta.name;
    let mut vram = fx.vram_pre.clone();
    let mut st = match r.render(&mut vram, fx.regs()) {
        Ok(s) => s,
        Err(e) => return Ok(RenderResult::Error(format!("{name:24} error: {e}"))),
    };
    for _ in 1..repeat {
        let mut again = fx.vram_pre.clone();
        let s2 = r.render(&mut again, fx.regs())?;
        st.gpu_busy = st.gpu_busy.min(s2.gpu_busy);
        st.gpu = st.gpu.min(s2.gpu);
        st.prep = st.prep.min(s2.prep);
        st.upload = st.upload.min(s2.upload);
        st.readback = st.readback.min(s2.readback);
    }
    let layout = FbLayout::from_write_regs(fx.regs());
    let d = diff::diff_framebuffer(&layout, &fx.vram_post, &vram, 4)?;
    let px = layout.width * layout.height;
    let tag = if fx.meta.is_nondeterministic() { " (hw nondeterministic)" } else { "" };
    // Against every run the console made of it (the fixture's and its repeats).
    let (hw, vk) = (layout.decode_rgba8(&fx.vram_post)?, layout.decode_rgba8(&vram)?);
    let mut samples: Vec<&[u8]> = vec![&hw];
    samples.extend(fx.repeats.iter().filter(|r| r.len() == hw.len()).map(|r| &r[..]));
    let var = diff::variation(&samples, &vk);
    // The render-time model, display off, against the console's range.
    let time = times.get(name.as_str()).and_then(|&(lo, hi)| {
        let v = accucast_core::vram::Vram::from_dump64(&fx.vram_pre)?;
        let w = accucast_pvr::timing::work(&v, fx.regs());
        Some(TimeScore { model: accucast_pvr::timing::done_at(&w, 0, |_| false)[2], lo, hi })
    });
    let mut line = format!(
        "{name:24} {:7} / {px} px differ ({:5.1}% match, max delta {:3})  dE00 max {:5.2} mean {:.4} >1 {:6} >2.3 {:6}{tag}",
        d.differing,
        100.0 * (px as f64 - d.differing as f64) / px as f64,
        d.max_channel_delta,
        d.de_max,
        d.de_sum / px as f64,
        d.de_over_1,
        d.de_over_2_3,
    );
    if var.samples > 1 {
        line += &format!(
            "  runs {} unstable {:6} outside {:6} (stable {:6}){}",
            var.samples,
            var.unstable,
            var.outside,
            var.stable_outside,
            if d.is_identical() { "" } else if var.within() { " WITHIN CONSOLE VARIATION" } else { "" }
        );
    }
    if let Some(t) = time {
        line += &format!("  time {:9} console {:9}..{:9} {:+6.2}%", t.model, t.lo, t.hi, 100.0 * t.err());
    }
    if stats {
        let ms = |t: std::time::Duration| t.as_secs_f64() * 1e3;
        line += &format!(
            "\n{:24} polys {:6} entries {:7} chains {:4}{} soft: chains {:4} edges {:5} depths {:6} planes {:5}  prep {:6.1} ms  gpu {:8.1} ms  busy {:8.2} ms  upload {:6.1} ms  back {:6.1} ms",
            "",
            st.polys,
            st.entries,
            st.chains,
            if st.sequential { " seq" } else { "    " },
            st.soft_chains,
            st.soft_edges,
            st.soft_depths,
            st.soft_planes,
            ms(st.prep),
            ms(st.gpu),
            ms(st.gpu_busy),
            ms(st.upload),
            ms(st.readback),
        );
    }
    if png {
        let (w, h) = (layout.width, layout.height);
        write_png(&out.join(format!("{name}.vk.png")), w, h, &layout.decode_rgba8(&vram)?)?;
        write_png(&out.join(format!("{name}.hw.png")), w, h, &layout.decode_rgba8(&fx.vram_post)?)?;
        write_png(&out.join(format!("{name}.diff.png")), w, h, &diff::diff_image(&layout, &fx.vram_post, &vram)?)?;
        write_png(&out.join(format!("{name}.de.png")), w, h, &diff::delta_e_image(&layout, &fx.vram_post, &vram)?)?;
    }
    Ok(RenderResult::Scored { line, identical: d.is_identical(), within: var.within(), repeated: var.samples > 1, time })
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Reset => {
            let tool = DcTool::locate(cli.ip)?;
            accucast_hil::dctool::send_reboot(&tool.ip)?;
            println!("RBOT sent to {}", tool.ip);
        }
        Cmd::Run { elf, timeout } => {
            DcTool::locate(cli.ip)?.run_elf(&elf, Duration::from_secs(timeout))?;
        }
        Cmd::Capture { name, description, timeout, each, only, scene_timeout, retries, repeat, reset_each } => {
            let root = repo_root();
            let test_dir = root.join("hil/tests").join(&name);
            let out_dir = root.join("hil/out").join(&name);
            std::fs::create_dir_all(&out_dir)?;
            for e in std::fs::read_dir(&out_dir)?.flatten() {
                if e.path().extension().is_some_and(|x| x == "bin") {
                    std::fs::remove_file(e.path())?;
                }
            }
            // KOS's environment must be sourced for kos-cc and Makefile.rules.
            let environ = std::env::var("KOS_ENVIRON")
                .map(PathBuf::from)
                .unwrap_or_else(|_| accucast_core::deps_dir().join("kos/environ.sh"));
            let st = Command::new("bash")
                .arg("-c")
                .arg(r#"source "$1" && make -C "$2" HIL_OUT_DIR="$3""#)
                .arg("bash")
                .arg(&environ)
                .arg(&test_dir)
                .arg(&out_dir)
                .status()
                .context("running make")?;
            if !st.success() {
                bail!("build of {name} failed");
            }
            let elf = test_dir.join(format!("{name}.elf"));
            let tool = DcTool::locate(cli.ip)?;
            let sel = out_dir.join("scenes.txt");
            let _ = std::fs::remove_file(&sel);
            let mut failed_scenes = Vec::new();
            let log = if each || !only.is_empty() {
                // With --only the names are taken as given (a scene that does not exist
                // reports no result). Otherwise the program lists its scenes, into
                // scene_names.txt (pvr_suite: a long listing on the dcload console
                // stalls it) or as "HIL: scene_name" lines.
                let names: Vec<String> = if !only.is_empty() {
                    only.clone()
                } else {
                    std::fs::write(&sel, "@list\n")?;
                    let list_file = out_dir.join("scene_names.txt");
                    let _ = std::fs::remove_file(&list_file);
                    let listing = tool.run_elf(&elf, Duration::from_secs(60))?;
                    let text = std::fs::read_to_string(&list_file).unwrap_or_default();
                    text.lines()
                        .map(str::to_string)
                        .chain(listing.lines().filter_map(|l| l.strip_prefix("HIL: scene_name ")).map(str::to_string))
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                };
                let mut all = String::new();
                for (i, scene) in names.iter().enumerate() {
                    println!("=== [{}/{}] {scene}", i + 1, names.len());
                    std::fs::write(&sel, format!("{scene}\n"))?;
                    let mut ok = false;
                    if reset_each {
                        accucast_hil::dctool::send_reboot(&tool.ip)?;
                        std::thread::sleep(Duration::from_secs(4));
                    }
                    for attempt in 0..=retries {
                        if attempt > 0 {
                            println!("--- retry {attempt}/{retries}: {scene}");
                        }
                        match tool.run_elf(&elf, Duration::from_secs(scene_timeout)) {
                            // KOS PVR API misuse (e.g. submitting to an
                            // unopened list) means the scene didn't draw what
                            // it claims to; never import it.
                            Ok(l) if l.lines().any(|x| x.starts_with("pvr_") && x.contains(": attempt to")) => {
                                println!("{scene}: KOS reported PVR list misuse; not importing (fix the scene)");
                                break;
                            }
                            Ok(l) if l.contains(&format!("HIL: result {scene} ")) => {
                                all.push_str(&l);
                                ok = true;
                                break;
                            }
                            Ok(l) => println!("{scene}: no result reported ({} bytes of output)", l.len()),
                            Err(e) => println!("{scene}: {e:#}"),
                        }
                    }
                    if !ok {
                        failed_scenes.push(scene.clone());
                    }
                }
                let _ = std::fs::remove_file(&sel);
                all
            } else {
                tool.run_elf(&elf, Duration::from_secs(timeout))?
            };
            std::fs::write(out_dir.join("console.log"), &log)?;
            if !each && only.is_empty() && !log.contains("HIL: done") {
                bail!("test did not report completion; see {}", out_dir.join("console.log").display());
            }
            let captured = chrono_like_now();
            let prefixes = Fixture::raw_prefixes(&out_dir);
            if prefixes.is_empty() {
                bail!("no captures found in {}", out_dir.display());
            }
            for prefix in &prefixes {
                let fx_name = if prefix.is_empty() { name.clone() } else { prefix.clone() };
                let key = if prefix.is_empty() { "-" } else { prefix.as_str() };
                // Dumps from an attempt that hung part-way may be stale or
                // half-written; only trust scenes that reported a result.
                if !log.contains(&format!("HIL: result {key} ")) {
                    println!("{fx_name}: skipped (no result reported this run)");
                    continue;
                }
                let desc = log
                    .lines()
                    .find_map(|l| l.strip_prefix(&format!("HIL: desc {fx_name} ")))
                    .map(str::to_string)
                    .unwrap_or_else(|| description.clone());
                let fixture_dir = root.join("fixtures").join(&fx_name);
                if repeat {
                    match Fixture::load(&fixture_dir).and_then(|fx| fx.add_repeat(&out_dir, prefix)) {
                        Ok(k) => println!("{fx_name}: repeat {k} stored"),
                        Err(e) => println!("{fx_name}: repeat not stored: {e:#}"),
                    }
                    continue;
                }
                // Keep hand-written findings across re-captures.
                let notes = std::fs::read(fixture_dir.join("meta.json"))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<FixtureMeta>(&b).ok())
                    .map(|m| m.notes)
                    .unwrap_or_default();
                let meta = FixtureMeta {
                    notes,
                    name: fx_name.clone(),
                    description: desc,
                    source: format!("hil/tests/{name}"),
                    captured: captured.clone(),
                    hw_rerender_matches: log
                        .lines()
                        .find_map(|l| l.strip_prefix(&format!("HIL: result {key} rerender_match=")))
                        .map(|v| v.trim() == "1"),
                };
                Fixture::import(&out_dir, prefix, &fixture_dir, &meta)?;
                let fx = Fixture::load(&fixture_dir)?;
                let layout = FbLayout::from_write_regs(fx.regs());
                write_png(&fixture_dir.join("expected.png"), layout.width, layout.height, &layout.decode_rgba8(&fx.vram_post)?)?;
                println!(
                    "{fx_name}: rerender_match={:?} {}x{} {:?}{}",
                    meta.hw_rerender_matches, layout.width, layout.height, layout.mode,
                    if layout.path64 { " (64-bit path)" } else { "" }
                );
            }
            for l in log.lines().filter(|l| l.starts_with("HIL: failed") || l.starts_with("HIL: error")) {
                println!("{l}");
            }
            if !failed_scenes.is_empty() {
                println!("scenes that did not complete: {}", failed_scenes.join(", "));
            }
        }
        Cmd::AddRepeats { name, only } => {
            let root = repo_root();
            let out_dir = root.join("hil/out").join(&name);
            for scene in &only {
                match Fixture::load(root.join("fixtures").join(scene)).and_then(|fx| fx.add_repeat(&out_dir, scene)) {
                    Ok(k) => println!("{scene}: repeat {k} stored"),
                    Err(e) => println!("{scene}: repeat not stored: {e:#}"),
                }
            }
        }
        Cmd::Import { raw_dir, fixture_dir, description } => {
            let name = fixture_dir.file_name().unwrap().to_string_lossy().into_owned();
            Fixture::import(&raw_dir, "", &fixture_dir, &FixtureMeta { name, description, ..Default::default() })?;
        }
        Cmd::FbPng { fixture, which, out } => {
            let fx = Fixture::load(&fixture)?;
            let layout = FbLayout::from_write_regs(fx.regs());
            let vram = match which.as_str() {
                "pre" => &fx.vram_pre,
                "post" => &fx.vram_post,
                _ => bail!("--which must be pre or post"),
            };
            write_png(&out, layout.width, layout.height, &layout.decode_rgba8(vram)?)?;
            println!("{layout:?}");
        }
        Cmd::Render { fixtures, out, no_png, stats, repeat } => {
            let dirs = if fixtures.is_empty() { Fixture::discover(&repo_root().join("fixtures")) } else { fixtures };
            std::fs::create_dir_all(&out)?;
            let r = accucast_pvr::render::Renderer::new()?;
            println!("device: {}", r.gpu.name);
            let times = console_render_times();
            let (mut exact, mut total, mut within, mut repeated) = (0, 0, 0, 0);
            let mut errs: Vec<f64> = Vec::new();
            for dir in &dirs {
                match render_one(&r, dir, &out, !no_png, stats, repeat.max(1), &times)? {
                    RenderResult::Error(line) => println!("{line}"),
                    RenderResult::Scored { line, identical, within: w, repeated: rep, time } => {
                        println!("{line}");
                        total += 1;
                        exact += usize::from(identical);
                        within += usize::from(!identical && w);
                        repeated += usize::from(rep);
                        errs.extend(time.map(|t| t.err()));
                    }
                }
            }
            println!(
                "{exact} / {total} fixtures bit-exact against the capture; {} within the console's own variation \
                 ({within} more: every pixel one the console produced in some run; {repeated} fixtures have repeat runs)",
                exact + within
            );
            if !errs.is_empty() {
                let inside = errs.iter().filter(|e| **e == 0.0).count();
                let within1 = errs.iter().filter(|e| e.abs() <= 0.01).count();
                let rms = (errs.iter().map(|e| e * e).sum::<f64>() / errs.len() as f64).sqrt();
                println!(
                    "render time (display off): {inside} / {} inside the console's range, {within1} within 1% of it, RMS outside {:.2}%",
                    errs.len(),
                    100.0 * rms
                );
            }
        }
        Cmd::Diff { fixture, actual_vram, png } => {
            let fx = Fixture::load(&fixture)?;
            let actual = std::fs::read(&actual_vram)?;
            let layout = FbLayout::from_write_regs(fx.regs());
            let d = diff::diff_framebuffer(&layout, &fx.vram_post, &actual, 16)?;
            print!("{d}");
            if let Some(p) = png {
                write_png(&p, layout.width, layout.height, &diff::diff_image(&layout, &fx.vram_post, &actual)?)?;
            }
            if !d.is_identical() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

fn chrono_like_now() -> String {
    Command::new("date")
        .arg("-u")
        .arg("+%Y-%m-%dT%H:%M:%SZ")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}
