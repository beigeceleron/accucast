//! `hil/tests/ta_eol_phase` on the emulator against the console (`hil/hw/ta_eol_phase.txt`,
//! `_2`, `_3`): an empty list's End Of List, alone or after a header, by CH2-DMA or store
//! queue, with 1x1 or 20x15 tiles, started at every 3rd line of the frame (the display on,
//! and off for two cases).
//!
//! For each case and start line, the emulator's times (the median of its two sweeps) must
//! be inside the console's range over its sweeps, or within 5% of their median, or inside
//! the range two steps either side; a case may miss at [`FEW`] lines. The probe's
//! within-a-line sweeps (`EO`) are not checked here. The cases the model is known to miss
//! are listed with why. `TA_EOL_PHASE_PRINT=1` prints the emulator's lines.
//!
//! The ELF is a build product (`make -C hil/tests/ta_eol_phase`, whose `_emu` build
//! prints its records); without it, or without the console's records, the test is skipped
//! with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// Known misses: (case and time, why), at more than [`FEW`] start lines; one is reported
/// as now right when it misses at no more.
const UNMODELLED: &[(&str, &str)] = &[
    // An empty list's End Of List with 1x1 tiles by store queue: one poll of the probe's
    // (~33 cycles) later than the console's, alone or after a header, the display on or
    // off (by CH2-DMA it is right: the console's End Of List comes ~35 cycles sooner
    // after a store queue's line than after a DMA's, the model's ~8 later).
    ("eol sq 1x1 l", "an End Of List by store queue"),
    ("hdr sq 1x1 l", "an End Of List by store queue"),
    ("hdr sq 1x1 off l", "an End Of List by store queue"),
    // With 20x15 tiles the console's times have two values ~33 apart, from run to run
    // and line to line; the model's by store queue is at the upper one.
    ("eol sq 20x15 l", "an End Of List by store queue"),
    ("hdr sq 20x15 l", "an End Of List by store queue"),
    // A two-line CH2-DMA's end: 92 cycles on the console, 84 here (one line's right; as
    // `ta_dma_time`'s short transfers, seen through the probe's polls).
    ("hdr dma 1x1 d", "a two-line DMA's end"),
    ("hdr dma 20x15 d", "a two-line DMA's end"),
    // A header and End Of List by CH2-DMA with 20x15 tiles: at the lines where the
    // display's bursts fall the model's list end meets one (1307 cycles against the
    // console's ~1160), at 8 to 10 of the 175 lines as the CPU's pace moves it (10 since
    // a cold branch target's fill after a stall starts later, `TARGET_LATE`, 2026-12-17).
    ("hdr dma 20x15 l", "where the display's bursts fall"),
];

/// (case, start line, time name) -> the times of each sweep.
type Times = BTreeMap<(String, u64, &'static str), Vec<u64>>;

fn parse(text: &str) -> Times {
    let mut t = Times::new();
    for l in text.lines().filter(|l| l.starts_with("EP ")) {
        let mut name = Vec::new();
        let mut line = 0;
        let mut times = Vec::new();
        for f in l.split_whitespace().skip(1) {
            match f.split_once('=') {
                Some(("L", v)) => line = v.parse().unwrap(),
                Some(("e" | "a", _)) => {}
                Some((k @ ("d" | "s" | "l"), v)) => {
                    let k: &'static str = match k {
                        "d" => "d",
                        "s" => "s",
                        _ => "l",
                    };
                    times.push((k, v.parse::<u64>().unwrap()));
                }
                _ => name.push(f),
            }
        }
        let name = name.join(" ");
        // (d is 0 for stores, s for DMA.)
        for (k, v) in times.into_iter().filter(|&(k, v)| v != 0 || k == "l") {
            t.entry((name.clone(), line, k)).or_default().push(v);
        }
    }
    t
}

/// The probe's step between start lines.
const STEP: i64 = 3;

/// Start lines a case may miss at (of 175).
const FEW: usize = 8;

fn median(v: &[u64]) -> u64 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

#[test]
fn an_end_of_list_takes_the_consoles_time_at_every_line() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/ta_eol_phase/ta_eol_phase_emu.elf");
    let Ok(bytes) = std::fs::read(&elf_path) else {
        eprintln!("skipping: {} not built", elf_path.display());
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
    let emu = parse(&console);
    if std::env::var_os("TA_EOL_PHASE_PRINT").is_some() {
        eprintln!("{console}");
    }
    let mut hw = Times::new();
    if !root.join("hil/hw/ta_eol_phase.txt").exists() {
        eprintln!("skipping: no console records");
        return;
    }
    for name in ["ta_eol_phase.txt", "ta_eol_phase_2.txt", "ta_eol_phase_3.txt"] {
        for (k, v) in parse(&std::fs::read_to_string(root.join("hil/hw").join(name)).unwrap()) {
            hw.entry(k).or_default().extend(v);
        }
    }
    let (mut bad, mut n) = (Vec::new(), 0);
    // Each case and time's misses: (start line, emulator, console's range).
    let mut missed: BTreeMap<String, Vec<(u64, u64, u64, u64)>> = BTreeMap::new();
    for (k, h) in &hw {
        let Some(e) = emu.get(k) else {
            bad.push(format!("{} L={} {}: not on the emulator", k.0, k.1, k.2));
            continue;
        };
        let e = median(e);
        let (lo, hi, med) = (*h.iter().min().unwrap(), *h.iter().max().unwrap(), median(h));
        // The bursts' ~58-line pattern, not to the line (`ta_strip_phase`): the times two
        // steps either side count too.
        let near = |d: i64| hw.get(&(k.0.clone(), (k.1 as i64 + d * STEP).max(0) as u64, k.2));
        let in_near = [-2, -1, 1, 2].iter().filter_map(|&d| near(d)).any(|v| {
            let (lo, hi) = (*v.iter().min().unwrap(), *v.iter().max().unwrap());
            (lo.saturating_sub(2)..=hi + 2).contains(&e)
        });
        let ok = (lo.saturating_sub(2)..=hi + 2).contains(&e) || e.abs_diff(med) * 20 <= med || in_near;
        n += 1;
        if !ok {
            missed.entry(format!("{} {}", k.0, k.2)).or_default().push((k.1, e, lo, hi));
        }
    }
    // A case may miss at a few lines (where the bursts fall to the line).
    let missed: BTreeMap<_, _> = missed.into_iter().filter(|m| m.1.len() > FEW).collect();
    for (name, m) in &missed {
        if !UNMODELLED.iter().any(|u| *name == u.0) {
            for (l, e, lo, hi) in m {
                bad.push(format!("{name} L={l}: emulator {e}, console {lo}..{hi}"));
            }
        }
    }
    for u in UNMODELLED.iter().filter(|u| !missed.contains_key(u.0)) {
        bad.push(format!("{}: listed as a known miss: now right at all but {FEW} lines at most", u.0));
    }
    assert!(n > 3000, "only {n} times compared");
    assert!(bad.is_empty(), "{} of {n} times:\n{}", bad.len(), bad.join("\n"));
}
