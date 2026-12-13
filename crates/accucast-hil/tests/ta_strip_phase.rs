//! `hil/tests/ta_strip_phase` on the emulator against the console (`hil/hw/ta_strip_phase.txt`,
//! `_2`, `_3`): the TA's time over full-screen strips, single triangles, sprites and
//! modifier volumes, and one-row strips, started at every 6th line of the frame, the
//! display on (and off for two cases). Strips take 16% longer started on the picture's
//! lines than in the blanking, held by the display's fetch bursts (`accucast_pvr::ta`'s
//! `BURST_*`); the other objects only at their End Of List.
//!
//! For each case and start line, the emulator's times (the median of its two sweeps) must
//! be inside the console's range over its sweeps, or within 5% of their median, or inside
//! the range two steps either side (the bursts' ~58-line pattern, not to the line). The
//! probe's within-a-line sweeps (`SO`) and the CPU's view of the bursts (`SB`) are what
//! the bursts were fitted to; they are not checked here. The cases the model is known to
//! miss are listed with why. `TA_STRIP_PHASE_PRINT=1` prints the emulator's lines.
//!
//! The ELF is a build product (`make -C hil/tests/ta_strip_phase`, whose `_emu` build
//! prints its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// Known misses: (case and time, why), at some start lines or all; one is reported as
/// now right when it misses at none.
const UNMODELLED: &[(&str, &str)] = &[
    // 64-byte vertices (textured two-volume): 5% quick at every line (the front end's cost
    // of them; `ta_list_time` the same).
    ("v64 full k=16 l", "64-byte vertices"),
    // One-tile-high quads, 16 in tile rows 0-15: 5% slow on the picture's lines.
    ("poly row k=16 l", "one-tile-high quads"),
    // One full-screen quad: one burst more than the console at a few lines.
    ("poly full k=1 l", "one burst more"),
    // The CPU's stores of full-screen quads: 4-6% long everywhere (the FIFO).
    ("poly full k=16 s", "the stores of full-screen quads"),
    ("f64 full k=16 s", "the stores of full-screen quads"),
    ("v32m full k=16 l", "one burst more"),
    // The CPU's stores of 16 full-screen modifier volume triangles: 4-6% long on the
    // picture's lines, where the start of each is held now and then (`ta::ARRAY_MOVE`); the
    // console's are the same at every line (its front end further ahead: `ta_list_time`).
    ("mod full k=16 s", "the stores of full-screen objects"),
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

fn median(v: &[u64]) -> u64 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

#[test]
fn strips_take_longer_on_the_pictures_lines() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/ta_strip_phase/ta_strip_phase_emu.elf");
    let Ok(bytes) = std::fs::read(&elf_path) else {
        eprintln!("skipping: {} not built", elf_path.display());
        return;
    };
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    let mut f = accucast_core::sh4::fast::FastCore::new();
    f.jit = true;
    m.fast = Some(Box::new(f));
    m.boot_dcload(&Elf::parse(&bytes).unwrap());
    let stop = m.run(8_000_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{}", &console[console.len().saturating_sub(2000)..]);
    let emu = parse(&console);
    if std::env::var_os("TA_STRIP_PHASE_PRINT").is_some() {
        eprintln!("{console}");
    }
    let mut hw = Times::new();
    for name in ["ta_strip_phase.txt", "ta_strip_phase_2.txt", "ta_strip_phase_3.txt"] {
        for (k, v) in parse(&std::fs::read_to_string(root.join("hil/hw").join(name)).unwrap()) {
            hw.entry(k).or_default().extend(v);
        }
    }
    let (mut bad, mut n) = (Vec::new(), 0);
    let mut missed = std::collections::BTreeSet::new();
    for (k, h) in &hw {
        let Some(e) = emu.get(k) else {
            bad.push(format!("{} L={} {}: not on the emulator", k.0, k.1, k.2));
            continue;
        };
        let e = median(e);
        let (lo, hi, med) = (*h.iter().min().unwrap(), *h.iter().max().unwrap(), median(h));
        // Inside the picture's lines the console has a few lines every ~57 where strips
        // are slowed less (1% for k=16, 6% for one quad), which the model does not have:
        // the times two steps either side count too.
        let near = |d: i64| hw.get(&(k.0.clone(), (k.1 as i64 + d * STEP).max(0) as u64, k.2));
        let in_near = [-2, -1, 1, 2].iter().filter_map(|&d| near(d)).any(|v| {
            let (lo, hi) = (*v.iter().min().unwrap(), *v.iter().max().unwrap());
            (lo.saturating_sub(2)..=hi + 2).contains(&e)
        });
        let ok = (lo.saturating_sub(2)..=hi + 2).contains(&e) || e.abs_diff(med) * 20 <= med || in_near;
        let name = format!("{} {}", k.0, k.2);
        let known = UNMODELLED.iter().any(|u| name == u.0);
        n += 1;
        if !ok {
            missed.insert(name);
            if !known {
                bad.push(format!("{} L={} {}: emulator {e}, console {lo}..{hi}", k.0, k.1, k.2));
            }
        }
    }
    for u in UNMODELLED.iter().filter(|u| !missed.contains(u.0)) {
        bad.push(format!("{}: listed as a known miss: now right at every line", u.0));
    }
    assert!(n > 2000, "only {n} times compared");
    assert!(bad.is_empty(), "{} of {n} times:\n{}", bad.len(), bad.join("\n"));
}
