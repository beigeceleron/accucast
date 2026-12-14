//! `hil/tests/ta_ol_addr` on the emulator against the console (`hil/hw/ta_ol_addr.txt`,
//! `_2`, `_3`): strips of four untextured vertices over 1, 2 or 4 tiles of a tile row,
//! with the parameters and the object lists in nine places of video memory (the same
//! SDRAM bank or another, blocks of 8, 16 or 32 words) and the strips in the same tiles,
//! along a row, or by turns in 2 to 15 tile rows, by one CH2-DMA with the display off,
//! each case at two counts.
//!
//! What a strip costs is the difference of the two counts' list ends over the strips
//! between (cases of fewer than [`MIN_STRIPS`] strips are not held: a poll of the probe
//! is 2% of them). A layout's cases must each be within [`TOLERANCE`] of the console's
//! and [`RMS`] over them all. `TA_OL_ADDR_PRINT=1` prints each case.
//!
//! The ELF is a build product (`make -C hil/tests/ta_ol_addr`, whose `_emu` build prints
//! its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// How far (percent) a case's cycles a strip may be from the console's, and the cases of
/// a layout together (root mean square).
const TOLERANCE: f64 = 8.0;
const RMS: f64 = 4.0;
const MIN_STRIPS: u32 = 100;

/// (layout, sequence, w) -> count -> list end times.
type Times = BTreeMap<(String, String, u32), BTreeMap<u32, Vec<u64>>>;

fn parse(text: &str, into: &mut Times) {
    for l in text.lines().filter(|l| l.starts_with("OA ")) {
        let kv: BTreeMap<&str, &str> = l.split_whitespace().skip(1).filter_map(|f| f.split_once('=')).collect();
        let n = |k: &str| kv[k].parse::<u32>().unwrap();
        let key = (kv["L"].to_string(), kv["q"].to_string(), n("w"));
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
fn tile_entries_cost_by_their_sdram_bank_and_row() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let Ok(bytes) = std::fs::read(root.join("hil/tests/ta_ol_addr/ta_ol_addr_emu.elf")) else {
        eprintln!("skipping: hil/tests/ta_ol_addr/ta_ol_addr_emu.elf not built");
        return;
    };
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    let mut f = accucast_core::sh4::fast::FastCore::new();
    f.jit = true;
    m.fast = Some(Box::new(f));
    m.boot_dcload(&Elf::parse(&bytes).unwrap());
    let stop = m.run(40_000_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{}", &console[console.len().saturating_sub(2000)..]);
    let (mut emu, mut hw) = (Times::new(), Times::new());
    parse(&console, &mut emu);
    for name in ["ta_ol_addr.txt", "ta_ol_addr_2.txt", "ta_ol_addr_3.txt"] {
        let Ok(text) = std::fs::read_to_string(root.join("hil/hw").join(name)) else {
            eprintln!("skipping: no console records");
            return;
        };
        parse(&text, &mut hw);
    }
    let print = std::env::var_os("TA_OL_ADDR_PRINT").is_some();
    // layout -> each case's name and emulator / console - 1 (percent).
    let mut layouts: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
    let mut bad = Vec::new();
    for (k, h) in hw.iter().filter(|(_, h)| h.keys().next_back().is_some_and(|&n| n >= MIN_STRIPS)) {
        let name = format!("{} {} w={}", k.0, k.1, k.2);
        let (Some(h), Some(e)) = (slope(h), emu.get(k).and_then(slope)) else {
            bad.push(format!("{name}: not on the emulator"));
            continue;
        };
        if print {
            eprintln!("{name}: emulator {e:.1} console {h:.1} {:+.1}%", 100.0 * (e / h - 1.0));
        }
        layouts.entry(k.0.clone()).or_default().push((name, 100.0 * (e / h - 1.0)));
    }
    for (layout, cases) in &layouts {
        let rms = (cases.iter().map(|c| c.1 * c.1).sum::<f64>() / cases.len() as f64).sqrt();
        let worst = cases.iter().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap();
        eprintln!("{layout}: {} cases, rms {rms:.1}%, worst {} {:+.1}%", cases.len(), worst.0, worst.1);
        if rms > RMS || worst.1.abs() > TOLERANCE {
            bad.push(format!("{layout}: rms {rms:.1}%, worst {} {:+.1}%", worst.0, worst.1));
        }
    }
    assert!(layouts.len() >= 9, "only {} layouts compared", layouts.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
