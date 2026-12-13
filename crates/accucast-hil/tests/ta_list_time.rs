//! `hil/tests/ta_list_time` on the emulator against the console (`hil/hw/ta_list_time.txt`,
//! `_2`, `_3`): how long the TA takes over sprites, modifier volumes, 64-byte vertices,
//! headers alone and the lists other than the opaque one, timed by the probe with the
//! CPU's cycle counter, and which ISTNRM bit each list's end raises. Each of the
//! emulator's times (the median of a case's repeats after the first) must be inside the
//! console's range over the three runs (the repeats after each first), or within 5% of its
//! median. `TA_LIST_TIME_PRINT=1` prints the emulator's lines.
//! The cases the model is known to miss are listed with why.
//!
//! The ELF is a build product (`make -C hil/tests/ta_list_time`, whose `_emu` build prints
//! its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// Known misses: (case and time, why).
const UNMODELLED: &[(&str, &str)] = &[
    // 64-byte vertices (textured two-volume): 5-7% quick (the front end's cost of them).
    ("v64 op full k=16 n=4160 l7", "64-byte vertices"),
    ("v64 op full k=64 n=16448 s", "64-byte vertices"),
    ("v64 op full k=64 n=16448 l7", "64-byte vertices"),
    ("v64 tr full k=16 n=4160 l9", "64-byte vertices"),
    ("v64 tr full k=64 n=16448 s", "64-byte vertices"),
    ("v64 tr full k=64 n=16448 l9", "64-byte vertices"),
    // Sprites and modifier volume triangles each in another tile row than the one before:
    // quick in rows that hold entries, and modifier volume triangles in rows that hold none
    // yet cost about 40 cycles more each than sprites do.
    ("spr op row k=16 n=1088 l7", "objects in a new tile row each"),
    ("spr op row k=64 n=4160 l7", "objects in a new tile row each"),
    ("spr tr row k=16 n=1088 l9", "objects in a new tile row each"),
    ("spr tr row k=64 n=4160 l9", "objects in a new tile row each"),
    ("mod om row k=16 vol=1 n=1568 l8", "objects in a new tile row each"),
    ("mod om row k=16 vol=k n=1120 l8", "objects in a new tile row each"),
    ("mod om row k=64 vol=1 n=6176 s", "objects in a new tile row each"),
    ("mod om row k=64 vol=1 n=6176 l8", "objects in a new tile row each"),
    ("mod om row k=64 vol=k n=4192 l8", "objects in a new tile row each"),
    ("mod tm row k=16 vol=1 n=1568 l10", "objects in a new tile row each"),
    ("mod tm row k=16 vol=k n=1120 l10", "objects in a new tile row each"),
    ("mod tm row k=64 vol=1 n=6176 s", "objects in a new tile row each"),
    ("mod tm row k=64 vol=1 n=6176 l10", "objects in a new tile row each"),
    ("mod tm row k=64 vol=k n=4192 l10", "objects in a new tile row each"),
    ("mod om row k=16 vol=1 off n=1568 l8", "objects in a new tile row each"),
    ("mod om row k=16 vol=k off n=1120 l8", "objects in a new tile row each"),
    // Small single triangles, sprites and modifier volume triangles in tiles that hold
    // entries, started on line 100: 5-15% slower than with the display off (triangles in
    // one row 11 cycles each, by turns in two rows 25, sprites in 10-20 tiles 5-10); the
    // display's bursts hold them somehow, but full-screen ones not (`ta_strip_phase`).
    ("tri op row7 k=64 n=6208 s", "small objects and the display's bursts"),
    ("tri op row7 k=64 n=6208 l7", "small objects and the display's bursts"),
    ("tri op alt k=64 n=6208 s", "small objects and the display's bursts"),
    ("tri op alt k=64 n=6208 l7", "small objects and the display's bursts"),
    ("spr op row7 k=64 n=4160 s", "small objects and the display's bursts"),
    ("spr op half k=64 n=4160 s", "small objects and the display's bursts"),
    ("spr op half k=64 n=4160 l7", "small objects and the display's bursts"),
    ("spr op col k=64 n=4160 s", "small objects and the display's bursts"),
    ("spr op col k=64 n=4160 l7", "small objects and the display's bursts"),
    ("mod om half k=64 vol=k n=4192 l8", "small objects and the display's bursts"),
    ("mod om col k=64 vol=k n=4192 s", "small objects and the display's bursts"),
    ("mod om col k=64 vol=k n=4192 l8", "small objects and the display's bursts"),
    // The same with the display off, 5-6% quick: the End Of List's 3.2 a tile
    // (`ta_strip_phase`) leaves them short.
    ("tri op row7 k=64 off n=6208 l7", "small objects: the End Of List"),
    ("spr op col k=64 off n=4160 l7", "small objects: the End Of List"),
    // 64 one-tile-high quads in one row: 5.5% slow (`STRIP_END` fits the other probes).
    ("poly op row7 k=64 n=8256 l7", "strips in one row"),
    // Full-screen single triangles in a row: 4.2 cycles a tile on the console, 4 here.
    ("tri op full k=64 n=6208 s", "merged triangles: 4.2 a tile"),
    ("tri op full k=64 n=6208 l7", "merged triangles: 4.2 a tile"),
    ("tri op full k=64 off n=6208 s", "merged triangles: 4.2 a tile"),
    ("tri op full k=64 off n=6208 l7", "merged triangles: 4.2 a tile"),
    // A volume of 16 full-screen triangles: the CPU held 5.5% longer than on the console.
    ("mod om full k=16 vol=k n=1120 s", "the FIFO with a volume's last header"),
    ("mod tm full k=16 vol=k n=1120 s", "the FIFO with a volume's last header"),
];

/// One step of an End Of List's time (cycles).
const EOL_STEP: u64 = 192;

/// (case, time name) -> the times of each repeat but the first.
type Times = BTreeMap<(String, String), Vec<u64>>;

fn parse(text: &str) -> Times {
    let mut t = Times::new();
    for l in text.lines().filter(|l| l.starts_with("DL ")) {
        let (mut key, mut times) = (Vec::new(), Vec::new());
        for f in l.split_whitespace().skip(1) {
            match f.split_once('=') {
                Some((k, v)) if v.contains(',') => {
                    times.push((k.to_string(), v.split(',').skip(1).map(|x| x.parse().unwrap()).collect::<Vec<u64>>()))
                }
                Some(("err", _)) => {}
                _ => key.push(f),
            }
        }
        for (k, v) in times {
            t.entry((key.join(" "), k)).or_default().extend(v);
        }
    }
    t
}

/// The median, the lower of the middle two of an even count (two repeats: the quicker,
/// the one a refresh did not land in).
fn median(v: &[u64]) -> u64 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

#[test]
fn the_ta_takes_the_consoles_time_over_every_list() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/ta_list_time/ta_list_time_emu.elf");
    let Ok(bytes) = std::fs::read(&elf_path) else {
        eprintln!("skipping: {} not built", elf_path.display());
        return;
    };
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    let mut f = accucast_core::sh4::fast::FastCore::new();
    f.jit = true;
    m.fast = Some(Box::new(f));
    m.boot_dcload(&Elf::parse(&bytes).unwrap());
    let stop = m.run(1_000_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{}", &console[console.len().saturating_sub(2000)..]);
    let emu = parse(&console);
    if std::env::var_os("TA_LIST_TIME_PRINT").is_some() {
        eprintln!("{console}");
    }
    let mut hw = Times::new();
    for name in ["ta_list_time.txt", "ta_list_time_2.txt", "ta_list_time_3.txt"] {
        for (k, v) in parse(&std::fs::read_to_string(root.join("hil/hw").join(name)).unwrap()) {
            hw.entry(k).or_default().extend(v);
        }
    }
    let (mut bad, mut n) = (Vec::new(), 0);
    for (k, h) in &hw {
        let name = format!("{} {}", k.0, k.1);
        let Some(e) = emu.get(k) else {
            bad.push(format!("{name}: not on the emulator"));
            continue;
        };
        let e = median(e);
        let (lo, hi, med) = (*h.iter().min().unwrap(), *h.iter().max().unwrap(), median(h));
        // A list's end moves by steps of 160-190 cycles from run to run (the display's
        // reads of texture memory, `ta_dma_time`): one step either side of the range.
        let slack = if k.1.starts_with('l') { EOL_STEP } else { 2 };
        let ok = (lo.saturating_sub(slack)..=hi + slack).contains(&e) || e.abs_diff(med) * 20 <= med;
        let known = UNMODELLED.iter().any(|u| u.0 == name);
        n += 1;
        if ok == known {
            bad.push(format!(
                "{name}: emulator {e}, console {lo}..{hi}{}",
                if known { " (listed as a known miss: now right)" } else { "" }
            ));
        }
    }
    assert!(n > 200, "only {n} times compared");
    assert!(bad.is_empty(), "{} of {n} times:\n{}", bad.len(), bad.join("\n"));
}
