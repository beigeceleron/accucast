//! `hil/tests/ta_box_cost` on the emulator against the console (`hil/hw/ta_box_cost.txt`,
//! `_2`, `_3`): strips of four untextured vertices (a quad filling its box, or a zigzag)
//! and single triangles over boxes of 1 to 300 tiles, every strip in the same tiles or
//! each a tile on from the last (along the row and down, along the row only, down only),
//! by one CH2-DMA with the display off, each case at two counts.
//!
//! What a strip costs is the difference of the two counts' list ends over the strips
//! between. A shape's cases must each be within [`TOLERANCE`] of the console's and
//! [`RMS`] over them all, but for the shapes listed in [`UNMODELLED`]: those must miss.
//! `TA_BOX_COST_PRINT=1` prints each case.
//!
//! The ELF is a build product (`make -C hil/tests/ta_box_cost`, whose `_emu` build prints
//! its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// How far (percent) a case's cycles a strip may be from the console's, and the cases of
/// a shape together (root mean square).
const TOLERANCE: f64 = 12.0;
const RMS: f64 = 5.0;

/// Known misses: (shape, why).
const UNMODELLED: &[(&str, &str)] = &[
    // Single triangles are array objects: their tiles' entries do not go by where in
    // video memory they are written, as strips' do (`ta::OL_ROW`). Each elsewhere than
    // the last, the model's are up to 40% slow in one tile and 25% quick in eight.
    ("t", "array objects' entries by their place in video memory"),
];

/// (shape, w, h, place) -> count -> list end times.
type Times = BTreeMap<(String, u32, u32, String), BTreeMap<u32, Vec<u64>>>;

fn parse(text: &str, into: &mut Times) {
    for l in text.lines().filter(|l| l.starts_with("BC ")) {
        let kv: BTreeMap<&str, &str> = l.split_whitespace().skip(1).filter_map(|f| f.split_once('=')).collect();
        let n = |k: &str| kv[k].parse::<u32>().unwrap();
        let key = (kv["z"].to_string(), n("w"), n("h"), kv["p"].to_string());
        into.entry(key).or_default().entry(n("k")).or_default().extend(kv["l"].split(',').map(|x| x.parse::<u64>().unwrap()));
    }
}

fn median(v: &[u64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2] as f64
}

/// Cycles a strip between a case's two counts.
fn slope(counts: &BTreeMap<u32, Vec<u64>>) -> Option<f64> {
    let ((k0, t0), (k1, t1)) = (counts.iter().next()?, counts.iter().next_back()?);
    (k0 != k1).then(|| (median(t1) - median(t0)) / (k1 - k0) as f64)
}

#[test]
fn a_strips_tiles_cost_by_where_their_entries_go() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let Ok(bytes) = std::fs::read(root.join("hil/tests/ta_box_cost/ta_box_cost_emu.elf")) else {
        eprintln!("skipping: hil/tests/ta_box_cost/ta_box_cost_emu.elf not built");
        return;
    };
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    let mut f = accucast_core::sh4::fast::FastCore::new();
    f.jit = true;
    m.fast = Some(Box::new(f));
    m.boot_dcload(&Elf::parse(&bytes).unwrap());
    let stop = m.run(20_000_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{}", &console[console.len().saturating_sub(2000)..]);
    let (mut emu, mut hw) = (Times::new(), Times::new());
    parse(&console, &mut emu);
    for name in ["ta_box_cost.txt", "ta_box_cost_2.txt", "ta_box_cost_3.txt"] {
        let Ok(text) = std::fs::read_to_string(root.join("hil/hw").join(name)) else {
            eprintln!("skipping: no console records");
            return;
        };
        parse(&text, &mut hw);
    }
    let print = std::env::var_os("TA_BOX_COST_PRINT").is_some();
    // shape -> each case's name and emulator / console - 1 (percent).
    let mut shapes: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
    let mut bad = Vec::new();
    for (k, h) in &hw {
        let name = format!("{} {}x{} {}", k.0, k.1, k.2, k.3);
        let (Some(h), Some(e)) = (slope(h), emu.get(k).and_then(slope)) else {
            bad.push(format!("{name}: not on the emulator"));
            continue;
        };
        if print {
            eprintln!("{name}: emulator {e:.1} console {h:.1} {:+.1}%", 100.0 * (e / h - 1.0));
        }
        shapes.entry(k.0.clone()).or_default().push((name, 100.0 * (e / h - 1.0)));
    }
    for (shape, cases) in &shapes {
        let rms = (cases.iter().map(|c| c.1 * c.1).sum::<f64>() / cases.len() as f64).sqrt();
        let worst = cases.iter().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap();
        let known = UNMODELLED.iter().any(|u| u.0 == shape);
        eprintln!("{shape}: {} cases, rms {rms:.1}%, worst {} {:+.1}%", cases.len(), worst.0, worst.1);
        let ok = rms <= RMS && worst.1.abs() <= TOLERANCE;
        if ok == known {
            bad.push(format!(
                "{shape}: rms {rms:.1}%, worst {} {:+.1}%{}",
                worst.0,
                worst.1,
                if known { " (listed as a known miss: now right)" } else { "" }
            ));
        }
    }
    assert!(shapes.len() >= 3, "only {} shapes compared", shapes.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
