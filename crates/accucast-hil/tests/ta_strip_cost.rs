//! `hil/tests/ta_strip_cost` on the emulator against the console (`hil/hw/ta_strip_cost.txt`,
//! `_2`, `_3`): strips of 3-16 vertices (untextured and textured 32-byte, textured
//! float-colour 64-byte) over 1-4 tiles, the headers' Strip_Len 2, 6, 4 and 1, a header
//! before each strip or one for all, sent by one CH2-DMA with the display off, timed to
//! the list's end.
//!
//! For each vertex format and Strip_Len, the emulator's times over the cases (strips of
//! every length and box; the 36- and 64-tile boxes left out: their tiles' blocks overflow)
//! must average within [`TOLERANCE`] of the console's, but for the pairs listed in
//! [`UNMODELLED`]. Single cases are not held (6% RMS, the worst 20% off, since a strip's
//! parts are stored as they fill and the front end waits with a part that waits for the
//! write queue, 2026-12-14). `TA_STRIP_COST_PRINT=1` prints each case.
//!
//! The ELF is a build product (`make -C hil/tests/ta_strip_cost`, whose `_emu` build
//! prints its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// How far (percent) the average may be from the console's.
const TOLERANCE: f64 = 6.0;

/// Known misses: (format and Strip_Len, why).
const UNMODELLED: &[(&str, &str)] = &[
    // Strip_Len 1: each triangle its own part, so a single triangle (an array entry): the
    // model's 32-byte ones 7-9% slow (their start's 22 cycles; without them
    // `ta_small_phase` and `ta_clip_time` fail).
    ("u32 L1", "single triangles' start"),
    ("t32 L1", "single triangles' start"),
    // Textured 32-byte vertices in parts of six triangles: 18 cycles a vertex on the
    // console, the model's front end 20 (`system::TaClock::VERTEX_TEX`: what three games'
    // frames fit, `ta_game_replay`).
    ("t32 L6", "the front end's textured vertex"),
];

/// (format, vertices, tiles, header each, Strip_Len) -> list end times.
type Times = BTreeMap<(String, u32, u32, u32, u32), Vec<u64>>;

fn parse(text: &str) -> Times {
    let mut t = Times::new();
    for l in text.lines().filter(|l| l.starts_with("SC ")) {
        let kv: BTreeMap<&str, &str> = l.split_whitespace().skip(1).filter_map(|f| f.split_once('=')).collect();
        let n = |k: &str| kv[k].parse::<u32>().unwrap();
        let key = (kv["f"].to_string(), n("n"), n("s"), n("h"), kv.get("L").map_or(2, |v| v.parse().unwrap()));
        t.entry(key).or_default().extend(kv["l"].split(',').map(|x| x.parse::<u64>().unwrap()));
    }
    t
}

fn median(v: &[u64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2] as f64
}

#[test]
fn strips_average_the_consoles_time_by_format_and_strip_len() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let Ok(bytes) = std::fs::read(root.join("hil/tests/ta_strip_cost/ta_strip_cost_emu.elf")) else {
        eprintln!("skipping: hil/tests/ta_strip_cost/ta_strip_cost_emu.elf not built");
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
    let mut hw = Times::new();
    for name in ["ta_strip_cost.txt", "ta_strip_cost_2.txt", "ta_strip_cost_3.txt"] {
        let Ok(text) = std::fs::read_to_string(root.join("hil/hw").join(name)) else {
            eprintln!("skipping: no console records");
            return;
        };
        for (k, v) in parse(&text) {
            hw.entry(k).or_default().extend(v);
        }
    }
    let print = std::env::var_os("TA_STRIP_COST_PRINT").is_some();
    // (format, Strip_Len) -> each case's emulator / console - 1.
    let mut groups: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut bad = Vec::new();
    for (k, h) in hw.iter().filter(|(k, _)| k.2 < 36) {
        let Some(e) = emu.get(k) else {
            bad.push(format!("{k:?}: not on the emulator"));
            continue;
        };
        let r = median(e) / median(h) - 1.0;
        if print {
            eprintln!("{} n={} s={} h={} L={}: emulator {} console {} {:+.1}%", k.0, k.1, k.2, k.3, k.4, median(e), median(h), 100.0 * r);
        }
        groups.entry(format!("{} L{}", k.0, k.4)).or_default().push(r);
    }
    for (g, v) in &groups {
        let mean = 100.0 * v.iter().sum::<f64>() / v.len() as f64;
        let known = UNMODELLED.iter().any(|u| u.0 == g);
        eprintln!("{g}: {} cases, emulator {mean:+.1}% on average", v.len());
        if (mean.abs() <= TOLERANCE) == known {
            bad.push(format!(
                "{g}: emulator {mean:+.1}% on average{}",
                if known { " (listed as a known miss: now right)" } else { "" }
            ));
        }
    }
    assert!(groups.len() >= 12, "only {} groups compared", groups.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
