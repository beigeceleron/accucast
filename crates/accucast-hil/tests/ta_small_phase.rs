//! `hil/tests/ta_small_phase` on the emulator against the console (`hil/hw/ta_small_phase.txt`,
//! `_2`, `_3`): the TA's time over 64 small single triangles, sprites and modifier volume
//! triangles in tiles that already hold entries (`ta_list_time`'s shapes), started at every
//! 6th line of the frame, the display on (and off for three cases).
//!
//! For each case and start line, the emulator's times (the median of its two sweeps) must
//! be inside the console's range over its sweeps, or within 5% of their median, or inside
//! the range two steps either side; a case may miss at [`FEW`] lines. The probe's
//! within-a-line sweeps (`SO`) are not checked here. The cases the model is known to miss are listed with why.
//! `TA_SMALL_PHASE_PRINT=1` prints the emulator's lines.
//!
//! The ELF is a build product (`make -C hil/tests/ta_small_phase`, whose `_emu` build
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
    // With the display off too (`ta_list_time` the same): 64 sprites in one tile column 5%
    // quick; the list ends of a volume in one column, of volumes each in a new row, and of
    // triangles in one row 5-6% quick.
    ("spr col k=64 s", "the display off too"),
    ("spr col k=64 l", "the display off too"),
    ("spr col k=64 off s", "the display off too"),
    ("spr col k=64 off l", "the display off too"),
    ("mod col k=64 vol=k l", "the display off too"),
    ("mod col k=64 vol=k off l", "the display off too"),
    ("mod row k=64 vol=1 l", "the display off too"),
    ("tri row7 k=64 l", "the display off too"),
    ("tri row7 k=64 off l", "the display off too"),
    // Full-screen single triangles: 4.2 cycles a tile on the console, 4 here.
    ("tri full k=64 s", "merged triangles: 4.2 a tile"),
    ("tri full k=64 l", "merged triangles: 4.2 a tile"),
    // Objects that leave the binner a little time over each: on the picture's lines the
    // console's triangles in one row take 6% longer, sprites in half a row 8%; here 1% and
    // 0.4% (the binner catches up); sprites and modifier volumes in one row 8% and 5%,
    // here 11% (it does not).
    ("tri row7 k=64 s", "objects the binner keeps up with"),
    ("spr half k=64 s", "objects the binner keeps up with"),
    ("spr half k=64 l", "objects the binner keeps up with"),
    ("mod row7 k=64 vol=k s", "objects the binner keeps up with"),
    ("mod row7 k=64 vol=k l", "objects the binner keeps up with"),
];

/// (case, start line, time name) -> the times of each sweep.
type Times = BTreeMap<(String, u64, &'static str), Vec<u64>>;

fn parse(text: &str) -> Times {
    let mut t = Times::new();
    for l in text.lines().filter(|l| l.starts_with("SP ")) {
        let mut name = Vec::new();
        let (mut line, mut s, mut e) = (0, 0, 0);
        for f in l.split_whitespace().skip(1) {
            match f.split_once('=') {
                Some(("L", v)) => line = v.parse().unwrap(),
                Some(("s", v)) => s = v.parse().unwrap(),
                Some(("l", v)) => e = v.parse().unwrap(),
                Some(("e", _)) => {}
                _ => name.push(f),
            }
        }
        let name = name.join(" ");
        t.entry((name.clone(), line, "s")).or_default().push(s);
        t.entry((name, line, "l")).or_default().push(e);
    }
    t
}

/// The probe's step between start lines.
const STEP: i64 = 6;

/// Start lines a case may miss at (of 88).
const FEW: usize = 4;

fn median(v: &[u64]) -> u64 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

#[test]
fn small_objects_take_the_consoles_time_at_every_line() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/ta_small_phase/ta_small_phase_emu.elf");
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
    if std::env::var_os("TA_SMALL_PHASE_PRINT").is_some() {
        eprintln!("{console}");
    }
    let mut hw = Times::new();
    if !root.join("hil/hw/ta_small_phase.txt").exists() {
        eprintln!("skipping: no console records");
        return;
    }
    for name in ["ta_small_phase.txt", "ta_small_phase_2.txt", "ta_small_phase_3.txt"] {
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
