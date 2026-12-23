//! `hil/tests/pvr_timing` on the emulator against the console (`hil/hw/pvr_timing.txt`,
//! `pvr_timing2.txt`): the probe times its own renders with the CPU's cycle counter, so
//! each of its records is the emulator's render time (`accucast_pvr::timing`) as a
//! program sees it, and must be the console's within the tolerance, scene by scene. The
//! scenes the model does not cover yet are listed with why.
//!
//! The ELFs are build products (`make -C hil/tests/pvr_timing emu`, the PRINT builds,
//! which print their records); without them the tests are skipped with a note. They run
//! probes of a few hundred renders each on the fast core, minutes in all, hence ignored:
//!
//!   cargo test --release -p accucast-hil --test render_time -- --ignored

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// Scenes the model is known to miss, and why (`accucast_pvr::timing`'s NOT list).
const UNMODELLED: &[(&str, &str)] = &[
    ("op_grid_16", "the frame right, ISP done 3.4% early: how far the ISP runs ahead of small polygons"),
    ("op_grid_8", "the frame right, ISP done 4.0% early: the same"),
    ("op_dots_4", "four tiny polygons a tile: 0.45% under"),
    ("op_dots_16", "sixteen: 0.31% over (a setup the background does not hide costs ~73 in a tile with one, 78.0 in a tile without)"),
    ("tr_layers_1_888", "24-bit: the display's reads slow a TSP-bound render a little (display on)"),
    ("tex_size_32_bil", "the texture cache"),
    ("tex_size_1024_bil", "the texture cache"),
    ("tex_size_1024", "the texture cache"),
];

type Times = BTreeMap<(String, u32, u32), Vec<[u64; 3]>>;

fn parse(text: &str) -> Times {
    let mut t = Times::new();
    for l in text.lines().filter(|l| l.starts_with("R ")) {
        let f: Vec<&str> = l.split_whitespace().collect();
        let n = |i: usize| f[i].parse::<u64>().unwrap();
        t.entry((f[1].to_string(), n(2) as u32, n(3) as u32)).or_default().push([n(5), n(6), n(7)]);
    }
    t
}

fn median(v: &mut [u64]) -> u64 {
    v.sort_unstable();
    v[v.len() / 2]
}

/// A probe run on the emulator (the fast core): what it printed.
fn run(elf: &[u8], name: &str) -> String {
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    let mut f = accucast_core::sh4::fast::FastCore::new();
    f.jit = true;
    m.fast = Some(Box::new(f));
    m.boot_dcload(&Elf::parse(elf).unwrap());
    let stop = m.run(10_000_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{name}: {}", &console[console.len().saturating_sub(2000)..]);
    console
}

/// Round 13 (`hil/hw/pvr_timing13.txt`, three runs of it): the same renders with the
/// display's registers set for NTSC and PAL, interlaced and 240 lines, and VGA's 320x240,
/// at every 20th start line. The raster itself (the probe's M records: the last count, a
/// frame's and 100 counts' cycles, the field bit) and each render's time: the display's
/// reads slow a render by the lines they come on and how often.
///
///   cargo test --release -p accucast-hil --test render_time -- --ignored video_modes
#[test]
#[ignore = "runs a probe on the emulator (minutes)"]
fn video_modes_slow_renders_as_on_the_console() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/pvr_timing/pvr_timing13_emu.elf");
    let Ok(bytes) = std::fs::read(&elf_path) else {
        eprintln!("skipping: {} not built", elf_path.display());
        return;
    };
    let console = run(&bytes, "pvr_timing13_emu.elf");
    let hw = std::fs::read_to_string(root.join("hil/hw/pvr_timing13.txt")).unwrap();
    let mut bad = Vec::new();
    // The raster: "M <scene> maxline N frame C lines100 C field A B ...".
    let raster = |text: &str| -> BTreeMap<String, Vec<u64>> {
        let mut m = BTreeMap::new();
        for l in text.lines().filter(|l| l.starts_with("M ")) {
            let f: Vec<&str> = l.split_whitespace().collect();
            m.entry(f[1].to_string()).or_insert_with(|| [3, 5, 7, 9, 10].map(|i| f[i].parse::<u64>().unwrap()).to_vec());
        }
        m
    };
    let (hr, er) = (raster(&hw), raster(&console));
    assert!(hr.len() >= 14, "{}", hr.len());
    for (scene, h) in &hr {
        let Some(e) = er.get(scene) else {
            bad.push(format!("{scene}: no raster record on the emulator"));
            continue;
        };
        // (A frame and 100 counts to 100 cycles: the probe's own polling.)
        if h[0] != e[0] || h[3..] != e[3..] || h[1].abs_diff(e[1]) > 150 || h[2].abs_diff(e[2]) > 150 {
            bad.push(format!("{scene}: raster {e:?} on the emulator, {h:?} on the console"));
        }
    }
    // The renders: TSP done by the medians over the console's runs.
    let (want, emu) = (parse(&hw), parse(&console));
    let mut n = 0;
    for (k, h) in &want {
        // A 256x256 texture over 320x240 costs 5.5% less on the console than the model
        // has it, the display on or off: the texture's cost, not the display's.
        if k.0.starts_with("tex_320") {
            continue;
        }
        let Some(e) = emu.get(k) else {
            bad.push(format!("{k:?}: not on the emulator"));
            continue;
        };
        // 0.6% (interlaced, the model is 0.4% over all along); 32 bits a pixel 2%, and
        // on VGA only the fixed start line, as in rounds 1 and 2.
        let deep = k.0.contains("0888");
        if deep && k.0 == "empty_0888" && k.1 == 1 && k.2 != 40 {
            continue;
        }
        let tol = if deep && k.1 == 1 { 0.02 } else { 0.006 };
        let (hm, em) = (median(&mut h.iter().map(|r| r[2]).collect::<Vec<_>>()), median(&mut e.iter().map(|r| r[2]).collect::<Vec<_>>()));
        let err = (em as f64 - hm as f64) / hm as f64;
        if err.abs() > tol {
            bad.push(format!("{} display {} line {}: TSP {em} on the emulator, {hm} on the console ({:+.2}%)", k.0, k.1, k.2, err * 100.0));
        }
        n += 1;
    }
    eprintln!("{n} scene settings compared");
    assert!(n > 600, "{n}");
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
}

#[test]
#[ignore = "runs two probes on the emulator (minutes)"]
fn renders_take_the_consoles_time() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut bad = Vec::new();
    let mut n = 0;
    for (elf, hw) in [("pvr_timing_emu.elf", "pvr_timing.txt"), ("pvr_timing2_emu.elf", "pvr_timing2.txt")] {
        let elf_path = root.join("hil/tests/pvr_timing").join(elf);
        let Ok(bytes) = std::fs::read(&elf_path) else {
            eprintln!("skipping: {} not built", elf_path.display());
            return;
        };
        let console = run(&bytes, elf);
        let emu = parse(&console);
        let want = parse(&std::fs::read_to_string(root.join("hil/hw").join(hw)).unwrap());
        for (k, h) in &want {
            if UNMODELLED.iter().any(|u| u.0 == k.0) {
                continue;
            }
            // 24-bit with the display on: how much the display's reads slow the render
            // changes with the start line inside the picture too (the sweep falls from
            // line 220 on), not understood; only the fixed start line is held.
            if k.0.ends_with("888") && k.1 == 1 && k.2 != 40 {
                continue;
            }
            let Some(e) = emu.get(k) else {
                bad.push(format!("{k:?}: not on the emulator"));
                continue;
            };
            // TSP done (the frame) within 0.3%, ISP done within 2.5% (how far the ISP runs
            // ahead is modelled roughly: 320x240 is 2.3% early), by the medians of the
            // repeats (the console's display-on repeats differ by up to 0.3%).
            // Start lines other than 40 (the sweeps, one render each): 0.5% and 4%.
            let sweep = if k.2 == 40 { 1.0 } else { 1.7 };
            for (i, tol, what) in [(2, 0.003 * sweep, "TSP"), (1, 0.025 * sweep, "ISP")] {
                let (hm, em) = (median(&mut h.iter().map(|r| r[i]).collect::<Vec<_>>()), median(&mut e.iter().map(|r| r[i]).collect::<Vec<_>>()));
                let err = (em as f64 - hm as f64) / hm as f64;
                if err.abs() > tol {
                    bad.push(format!("{} display {} line {}: {what} {em} on the emulator, {hm} on the console ({:+.2}%)", k.0, k.1, k.2, err * 100.0));
                }
            }
            n += 1;
        }
    }
    eprintln!("{n} scene settings compared");
    assert!(n > 250, "{n}");
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
}

/// Presorted translucency (`tr_presort`, and `region_presort`'s half of the tiles): the
/// triangles that write their depth hide what comes behind them, which the TSP then does
/// not shade; each render the console's time within 1% (`hil/hw/pvr_render_times_1.txt`,
/// the display off).
#[test]
fn presorted_polygons_hide_those_behind_them() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join("hil/hw/pvr_render_times_1.txt")).unwrap();
    for name in ["tr_presort", "region_presort"] {
        let mut hw: Vec<u64> = text
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>())
            .filter(|f| f.len() >= 9 && f[1] == "render" && f[2] == name && f[7] == "disp=0")
            .map(|f| f[6].strip_prefix("tsp=").unwrap().parse().unwrap())
            .collect();
        let hw = median(&mut hw) as f64;
        let fx = accucast_hil::fixture::Fixture::load(root.join("fixtures").join(name)).unwrap();
        let vram = accucast_core::vram::Vram::from_dump64(&fx.vram_pre).unwrap();
        let w = accucast_pvr::timing::work(&vram, fx.regs());
        let model = accucast_pvr::timing::done_at(&w, 0, |_| false)[2] as f64;
        assert!((model / hw - 1.0).abs() < 0.01, "{name}: {model} against the console's {hw}");
    }
}
