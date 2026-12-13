//! `hil/tests/ta_clip_time` on the emulator against the console (`hil/hw/ta_clip_time.txt`,
//! `_2`, `_3`): the TA registers an object in its tiles one after another while its front
//! end goes on, so a user clip change sent `d` cycles after a full-screen polygon applies
//! to the tiles not yet registered. For each case and `d` the emulator's triangles
//! registered (`m`, the median of the repeats after the first) are checked against the
//! console's (the repeats after each first, three runs):
//!
//! - triangles (array entries), which the console bins at a steady rate: inside the
//!   console's range, or within 5% of its median;
//! - strips with the display off: within 20 registrations or 8% of the median (the model
//!   takes the average of a rate that pauses now and then);
//! - strips with the display on, whose console times vary from run to run by up to 150
//!   tiles (the display's reads of video memory): inside the range widened by 20.
//!
//! And pvr_suite's `user_clip` scene sent by KOS (`DK` lines): each record's tiles within
//! the console's range, widened by 5.
//!
//! The ELF is a build product (`make -C hil/tests/ta_clip_time`, whose `_emu` build prints
//! its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// Known misses: (case and d, why).
const UNMODELLED: &[(&str, &str)] = &[
    // Strips with the display on, started at a line's start (101-400): the console's are
    // held by the display's bursts less than the model's (5-15% fewer tiles registered by
    // `d`, where all nine console samples fell to one side; where in the line the first
    // burst falls?).
    ("in quad d=820", "the display's bursts"),
    ("in quad d=900", "the display's bursts"),
    ("in quad d=980", "the display's bursts"),
    ("mode six d=700", "the display's bursts"),
    ("mode six d=740", "the display's bursts"),
    ("mode six d=800", "the display's bursts"),
    ("mode six d=840", "the display's bursts"),
    ("mode six d=920", "the display's bursts"),
    ("mode six d=960", "the display's bursts"),
    ("rect quad d=780", "the display's bursts"),
    ("rect quad d=840", "the display's bursts"),
    ("rect quad d=880", "the display's bursts"),
    ("rect quad d=900", "the display's bursts"),
];

/// (case, d) -> the registrations of each repeat but the first.
type Counts = BTreeMap<(String, u32), Vec<u32>>;

fn parse(text: &str) -> (Counts, BTreeMap<String, Vec<u32>>) {
    let (mut dc, mut dk) = (Counts::new(), BTreeMap::<String, Vec<u32>>::new());
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        let kv = |k: &str| f.iter().find_map(|x| x.strip_prefix(k).and_then(|v| v.strip_prefix('=')));
        if f.first() == Some(&"DC") {
            let case = f[1..].iter().filter(|x| !x.contains('=')).cloned().collect::<Vec<_>>().join(" ");
            let d = kv("d").unwrap().parse().unwrap();
            let m = kv("m").unwrap().split(',').skip(1).map(|x| x.parse::<u32>().unwrap());
            dc.entry((case, d)).or_default().extend(m);
        } else if f.first() == Some(&"DK") && f[1] != "0" {
            // The first scene is the cold one (its records are not all found): the others.
            dk.entry(format!("rec {}", kv("rec").unwrap())).or_default().push(kv("n").unwrap().parse().unwrap());
        }
    }
    (dc, dk)
}

fn median(v: &[u32]) -> u32 {
    let mut v = v.to_vec();
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

#[test]
fn a_user_clip_change_reaches_the_tiles_not_yet_registered() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/ta_clip_time/ta_clip_time_emu.elf");
    let Ok(bytes) = std::fs::read(&elf_path) else {
        eprintln!("skipping: {} not built", elf_path.display());
        return;
    };
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    let mut f = accucast_core::sh4::fast::FastCore::new();
    f.jit = true;
    m.fast = Some(Box::new(f));
    m.boot_dcload(&Elf::parse(&bytes).unwrap());
    let stop = m.run(2_000_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{}", &console[console.len().saturating_sub(2000)..]);
    let (emu, emu_k) = parse(&console);
    let (mut hw, mut hw_k) = (Counts::new(), BTreeMap::<String, Vec<u32>>::new());
    for name in ["ta_clip_time.txt", "ta_clip_time_2.txt", "ta_clip_time_3.txt"] {
        let (c, k) = parse(&std::fs::read_to_string(root.join("hil/hw").join(name)).unwrap());
        for (key, v) in c {
            hw.entry(key).or_default().extend(v);
        }
        for (key, v) in k {
            hw_k.entry(key).or_default().extend(v);
        }
    }
    let (mut bad, mut n) = (Vec::new(), 0);
    for ((case, d), h) in &hw {
        let name = format!("{case} d={d}");
        let Some(e) = emu.get(&(case.clone(), *d)) else {
            bad.push(format!("{name}: not on the emulator"));
            continue;
        };
        let e = median(e);
        let (lo, hi, med) = (*h.iter().min().unwrap(), *h.iter().max().unwrap(), median(h));
        let strip = case.contains("quad") || case.contains("six");
        let ok = if !strip {
            (lo.saturating_sub(2)..=hi + 2).contains(&e) || e.abs_diff(med) * 20 <= med
        } else if case.ends_with("off") {
            e.abs_diff(med) <= 20 || e.abs_diff(med) * 25 <= med * 2
        } else {
            (lo.saturating_sub(20)..=hi + 20).contains(&e)
        };
        let known = UNMODELLED.iter().any(|u| u.0 == name);
        n += 1;
        if ok == known {
            bad.push(format!(
                "{name}: emulator {e}, console {lo}..{hi} (median {med}){}",
                if known { " (listed as a known miss: now right)" } else { "" }
            ));
        }
    }
    for (rec, h) in &hw_k {
        let (lo, hi) = (*h.iter().min().unwrap(), *h.iter().max().unwrap());
        match emu_k.get(rec) {
            Some(e) if e.iter().all(|&e| (lo.saturating_sub(5)..=hi + 5).contains(&e)) => {}
            e => bad.push(format!("user_clip {rec}: emulator {e:?}, console {lo}..{hi}")),
        }
        n += 1;
    }
    assert!(n > 900, "only {n} cases compared");
    assert!(bad.is_empty(), "{} of {n}:\n{}", bad.len(), bad.join("\n"));
}
