//! `hil/tests/pvr_timing` on the emulator against the console (`hil/hw/pvr_timing.txt`,
//! `pvr_timing2.txt`): the probe times its own renders with the CPU's cycle counter, so
//! each of its records is the emulator's render time (`accucast_pvr::timing`) as a
//! program sees it, and must be the console's within the tolerance, scene by scene. The
//! scenes the model does not cover yet are listed with why.
//!
//! The ELFs are build products (`make -C hil/tests/pvr_timing emu`, the PRINT builds,
//! which print their records); without them the test is skipped with a note. It runs two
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
    ("op_grid_16", "aligned 16x16 quads: 2.5% under (runs of 16)"),
    ("op_dots_16", "sixteen tiny polygons a tile: 16% under"),
    ("op_dots_4", "four tiny polygons a tile: 0.8% over"),
    ("op_grid_8", "the frame right, ISP done 3.8% early: how far the ISP runs ahead of small polygons"),
    ("op_grid_32", "small polygons: how far the ISP gets ahead"),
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
        let mut m = Machine::new(System::new().expect("a Vulkan device"));
        let mut f = accucast_core::sh4::fast::FastCore::new();
        f.jit = true;
        m.fast = Some(Box::new(f));
        m.boot_dcload(&Elf::parse(&bytes).unwrap());
        let stop = m.run(10_000_000_000);
        let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
        assert_eq!(stop, Stop::Exit, "{elf}: {}", &console[console.len().saturating_sub(2000)..]);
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
