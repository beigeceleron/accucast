//! `hil/tests/ta_game_replay` on the emulator against the console: a game's input to the
//! TA, recorded on the emulator (`ACCUCAST_TA_RECORD`), sent again at the game's pace
//! (`TR`: runs of lines by CH2-DMA when the game sent them) and as fast as the TA takes it
//! (`TB`: CH2-DMAs of 512 lines one after another), timed to each list's end. The
//! recordings come from a game's disc, so they, the probe's ELFs and the console's records
//! stay in `hil/out/ta_game_replay` (Dead or Alive 2's), `hil/out/ta_game_replay_ct`
//! (Crazy Taxi's) and `hil/out/ta_game_replay_jgr` (Jet Grind Radio's; a recording there is
//! named with `ct` or `jgr` before it; `hil/tools/ta_game_replay.sh`); without them the
//! test is skipped.
//!
//! For each recording, record kind and display on or off, each time (`end`, `dmat`, `at`'s
//! eighths, the list end bits) of the emulator (the median of its repeats) must be inside
//! the console's range or within [`TOLERANCE`] of its median, but for the kinds listed in
//! [`UNMODELLED`]. `TA_GAME_REPLAY_PRINT=1` prints every time.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// How far (per mille) from the console's median a time may be.
const TOLERANCE: u64 = 20;

/// Known misses: (record kind, kind and time, or recording and kind, why); reported as now
/// right when none of its times misses.
const UNMODELLED: &[(&str, &str)] = &[
    // As fast as the TA takes it (2026-12-14, strips' tile entries by their SDRAM rows,
    // `ta::OL_ROW`, and the display's bursts only for a framebuffer in the lists' chip
    // pair): Dead or Alive 2's seven frames 0.3-2.2% quick (they were -13% to +29%), Crazy
    // Taxi's three in the game 4-5% and its title 11%, Jet Grind Radio's three 3-6% (all
    // seven were 5-12% quick, the display off; on, the model lost 4-7% to bursts the
    // console does not have).
    ("TB", "the TA's pace on a game's strips"),
    // At the game's pace, the ~10,000 small CH2-DMAs' own times summed: 2.2-2.5% quick in
    // three frames of seven (~9 cycles a DMA); the list ends and the last DMA's end right.
    ("TR dmat", "small CH2-DMAs' start and end"),
    // Frame 2765 (two video frames long, 10,900 DMAs) at the game's pace: the emulator's
    // times move with where the probe's code and the recording fall in memory (9.36M,
    // 9.81M, 9.95M cycles to the end over three builds of the same probe) where the
    // console's do not (9.44M each): a fault of the CPU's or the bus's timing, not the TA's.
    ("ta_2765 TR", "the emulator's timing by the probe's layout"),
];

/// (record kind, display, time name) -> the times of each repeat.
type Times = BTreeMap<(String, u32, String), Vec<u64>>;

fn parse(text: &str) -> Times {
    let mut t = Times::new();
    for l in text.lines().filter(|l| l.starts_with("TR ") || l.starts_with("TB ")) {
        let kind = l[..2].to_string();
        let mut disp = 0;
        let mut v = Vec::new();
        for f in l.split_whitespace().skip(2) {
            let Some((k, x)) = f.split_once('=') else { continue };
            match k {
                "disp" => disp = x.parse().unwrap(),
                "rep" | "err" | "lag" => {}
                "at" => {
                    for (i, a) in x.split(',').enumerate() {
                        v.push((format!("at{}", i + 1), a.parse().unwrap()));
                    }
                }
                _ => v.push((k.to_string(), x.parse().unwrap())),
            }
        }
        for (k, x) in v {
            t.entry((kind.clone(), disp, k)).or_default().push(x);
        }
    }
    t
}

fn median(v: &[u64]) -> u64 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

#[test]
fn a_games_ta_input_takes_the_consoles_time() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    // (folder, what its recordings' names are given before them)
    let mut names: Vec<(std::path::PathBuf, String, String)> = Vec::new();
    for (folder, game) in [("hil/out/ta_game_replay", ""), ("hil/out/ta_game_replay_ct", "ct "), ("hil/out/ta_game_replay_jgr", "jgr ")] {
        let dir = root.join(folder);
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut found: Vec<String> = entries
            .filter_map(|e| e.ok()?.file_name().into_string().ok()?.strip_suffix("_emu.elf").map(str::to_string))
            .filter(|n| dir.join(format!("{n}_hw.txt")).exists())
            .collect();
        found.sort();
        names.extend(found.into_iter().map(|n| (dir.clone(), format!("{game}{n}"), n)));
    }
    if names.is_empty() {
        eprintln!("skipping: no recording with the console's records in hil/out/ta_game_replay*");
        return;
    }
    let print = std::env::var_os("TA_GAME_REPLAY_PRINT").is_some();
    let (mut bad, mut n, mut missed) = (Vec::new(), 0, std::collections::BTreeSet::new());
    for (dir, name, file) in &names {
        let bytes = std::fs::read(dir.join(format!("{file}_emu.elf"))).unwrap();
        let mut m = Machine::new(System::new().expect("a Vulkan device"));
        let mut f = accucast_core::sh4::fast::FastCore::new();
        f.jit = true;
        m.fast = Some(Box::new(f));
        m.boot_dcload(&Elf::parse(&bytes).unwrap());
        let stop = m.run(20_000_000_000);
        let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
        assert_eq!(stop, Stop::Exit, "{name}: {}", &console[console.len().saturating_sub(2000)..]);
        let emu = parse(&console);
        let mut hw = Times::new();
        for suf in ["", "_2", "_3", "_4"] {
            let Ok(text) = std::fs::read_to_string(dir.join(format!("{file}_hw{suf}.txt"))) else { continue };
            for (k, v) in parse(&text) {
                hw.entry(k).or_default().extend(v);
            }
        }
        for (k, h) in &hw {
            let Some(e) = emu.get(k) else {
                bad.push(format!("{name} {} disp={} {}: not on the emulator", k.0, k.1, k.2));
                continue;
            };
            let (e, med) = (median(e), median(h));
            if med == 0 && e == 0 {
                continue;
            }
            let (lo, hi) = (*h.iter().min().unwrap(), *h.iter().max().unwrap());
            let diff = e as f64 / med.max(1) as f64 * 100.0 - 100.0;
            if print {
                eprintln!("{name} {} disp={} {:5}: emulator {e:8} console {med:8} [{lo}-{hi}] {diff:+.2}%", k.0, k.1, k.2);
            }
            n += 1;
            if !(lo..=hi).contains(&e) && e.abs_diff(med) * 1000 > med * TOLERANCE {
                let full = format!("{} {}", k.0, k.2);
                let frame = format!("{name} {}", k.0);
                missed.insert(k.0.clone());
                missed.insert(full.clone());
                missed.insert(frame.clone());
                if !UNMODELLED.iter().any(|u| u.0 == k.0 || u.0 == full || u.0 == frame) {
                    bad.push(format!("{name} {} disp={} {}: emulator {e}, console {lo}..{hi} ({diff:+.1}%)", k.0, k.1, k.2));
                }
            }
        }
    }
    for u in UNMODELLED.iter().filter(|u| !missed.contains(u.0)) {
        bad.push(format!("{}: listed as a known miss ({}): now right", u.0, u.1));
    }
    assert!(n > 0, "no times compared");
    assert!(bad.is_empty(), "{} of {n} times:\n{}", bad.len(), bad.join("\n"));
}
