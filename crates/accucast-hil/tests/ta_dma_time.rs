//! `hil/tests/ta_dma_time` on the emulator against the console (`hil/hw/ta_dma_time.txt`,
//! `_2`, `_3`): how long CH2-DMA, the DMAC's own transfers and the TA take, and what they
//! cost the CPU, timed by the probe with the CPU's cycle counter. Each of the emulator's
//! times (the median of a case's repeats after the first) must be inside the console's
//! range over the three runs (the repeats after each first), or within 5% of its median.
//! `TA_DMA_TIME_PRINT=1` prints the emulator's lines.
//! The cases the model is known to miss are listed with why.
//!
//! The ELF is a build product (`make -C hil/tests/ta_dma_time`, whose `_emu` build prints
//! its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// Known misses: (case and time, why).
const UNMODELLED: &[(&str, &str)] = &[
    // The probe polls ISTNRM, a Holly register: on the console a poll is not held by the
    // transfer's lines, in the model it waits for a group's window, so a short transfer's
    // end is seen up to a poll later.
    ("ch2_tex n=32 d", "polls of ISTNRM held by the transfer's window"),
    ("ch2_tex n=64 d", "polls of ISTNRM held by the transfer's window"),
    ("ch2_tex n=128 d", "polls of ISTNRM held by the transfer's window"),
    // Four and sixteen one-tile-high quads by CH2-DMA, started on line 100: the list's
    // end 6-9% late, sixteen's DMA end 6% (by store queue they fit).
    ("ch2_ta row k=4 n=576 d", "a few one-tile-high quads by CH2-DMA"),
    // 64 of them, the display on: 4-7% slow (`ta_list_time`'s same quads: the model's
    // writes of them leave the display's bursts less room than the console's).
    ("ch2_ta row k=64 n=8256 d", "one-tile-high quads' writes and the display's bursts"),
    ("ch2_ta row k=64 n=8256 l", "one-tile-high quads' writes and the display's bursts"),
    ("sq_ta row k=64 n=8256 s", "one-tile-high quads' writes and the display's bursts"),
    // An End Of List with 20x15 tiles after a long wait: the list's end ~4% quick since
    // the CPU's pace moved (the fetch running on into the next line from a branch in a
    // line's third-to-last word, 2026-12-17); where it meets the display's bursts.
    ("eol tiles=20x15 wait=20000 l", "where the display's bursts fall"),
    // Four full-screen quads: the sender is done 9% early (the last line goes into the
    // FIFO when the first quad's writes are done: 1,050 cycles in the model, 1,160 on the
    // console; sixteen and sixty-four are right).
    ("ch2_ta full k=4 n=576 d", "the first full-screen quad's writes"),
    ("sq_ta full k=4 n=576 s", "the first full-screen quad's writes"),
    ("ch2_ta row k=16 n=2112 d", "a few one-tile-high quads by CH2-DMA"),
    ("ch2_ta row k=16 n=2112 l", "a few one-tile-high quads by CH2-DMA"),
    ("sq_ta tiny k=4 n=576 l", "one-tile quads"),
    // End Of Lists alone, started on line 100: with 1x1 tiles 184 cycles on the console,
    // 149 here (`ta_eol_phase`'s same End Of List, at every line of the frame and with
    // the display off, takes 166 on the console and 164 here: something of this probe's
    // before it); the others catch one burst of the display more or less than the
    // model's (its bursts' grid is fitted to `ta_strip_phase`).
    ("eol tiles=1x1 wait=0 l", "an End Of List on the picture's lines"),
    ("eol tiles=1x1 wait=20000 l", "an End Of List on the picture's lines"),
    ("eol tiles=10x8 wait=0 l", "an End Of List and the display's bursts"),
    ("eol tiles=32x15 wait=0 l", "an End Of List and the display's bursts"),
    // The CPU's accesses between a DMA's windows: one access a gap, the DMA put back by
    // what it overruns; under cycle-steal DMA 8-9% quick. Texture memory under CH2 also
    // waits for Holly's own writes there.
    ("cont vram ch2 b", "texture memory reads while CH2 writes texture memory"),
    ("cont unc cs b", "CPU accesses between cycle-steal units"),
    ("cont miss cs b", "CPU accesses between cycle-steal units"),
];

/// (case, time name) -> the times of each repeat but the first.
type Times = BTreeMap<(String, String), Vec<u64>>;

fn parse(text: &str) -> Times {
    let mut t = Times::new();
    for l in text.lines().filter(|l| l.starts_with("DT ")) {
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
fn dma_and_the_ta_take_the_consoles_time() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/ta_dma_time/ta_dma_time_emu.elf");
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
    if std::env::var_os("TA_DMA_TIME_PRINT").is_some() {
        eprintln!("{console}");
    }
    let mut hw = Times::new();
    for name in ["ta_dma_time.txt", "ta_dma_time_2.txt", "ta_dma_time_3.txt"] {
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
        let ok = (lo.saturating_sub(2)..=hi + 2).contains(&e) || e.abs_diff(med) * 20 <= med;
        let known = UNMODELLED.iter().any(|u| u.0 == name);
        n += 1;
        if ok == known {
            bad.push(format!(
                "{name}: emulator {e}, console {lo}..{hi}{}",
                if known { " (listed as a known miss: now right)" } else { "" }
            ));
        }
    }
    assert!(n > 100, "only {n} times compared");
    assert!(bad.is_empty(), "{} of {n} times:\n{}", bad.len(), bad.join("\n"));
}
