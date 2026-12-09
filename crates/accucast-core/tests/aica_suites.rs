//! The AICA probes run on the whole machine and compared with what the console printed
//! (`hil/hw/aica_*.txt`): the register block, the SH-4's write path to it and the
//! sample clock (`accucast_core::aica`).
//!
//! Left out of the comparisons, with the reason at each: state the boot ROM leaves
//! behind (these runs start KOS without it), the bus garbage of 8- and 16-bit writes,
//! and MIXS, which the slots overwrite every sample (which reads straddle a sample
//! depends on the exact timing).
//!
//! The ELFs are build products (`make -C hil/tests/<probe>` with the KOS toolchain) and
//! are not committed; a missing one skips its test with a note.
//!
//! The emulated SH-4 issues a G2 write some 30-40 cycles later than the console's (its
//! bus model's calibration, open): the comparisons of times from a write allow for it.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_core::maple::controller::{Controller, PadState};
use accucast_core::memmap::Dreamcast;
use accucast_core::rtc::Rtc;
use accucast_core::sh4::fast::FastCore;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn lines(s: &str, prefix: &str) -> Vec<String> {
    s.lines().filter(|l| l.starts_with(prefix)).map(String::from).collect()
}

fn hw(name: &str) -> String {
    std::fs::read_to_string(root().join("hil/hw").join(name)).unwrap()
}

/// Console output of `hil/tests/<probe>/<probe>.elf` on the fast core, or `None` if it
/// is not built.
fn run(probe: &str) -> Option<String> {
    run_from(probe, 0)
}

/// [`run`], with the chip's count of samples at `power_on` when the program starts
/// ([`accucast_core::aica::chip::Chip::power_on`]).
fn run_from(probe: &str, power_on: u64) -> Option<String> {
    let (stop, out) = run_to_stop_from(probe, power_on)?;
    assert_eq!(stop, Stop::Exit, "{probe} did not exit");
    Some(out)
}

/// A probe's run: how it stopped and what it printed (None if it is not built).
fn run_to_stop(probe: &str) -> Option<(Stop, String)> {
    run_to_stop_from(probe, 0)
}

fn run_to_stop_from(probe: &str, power_on: u64) -> Option<(Stop, String)> {
    let path = root().join("hil/tests").join(probe).join(format!("{probe}.elf"));
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/{probe})", path.display());
        return None;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    let (controller, handle) = Controller::new();
    handle.set(PadState::default());
    m.mem().maple.ports[0] = Some(Box::new(controller));
    m.mem().rtc = Rtc::new((1_795_737_600 + accucast_core::rtc::UNIX_DELTA) as u32);
    if power_on != 0 {
        m.mem().aica.inspect(move |c| c.power_on = power_on);
    }
    m.boot_dcload(&elf);
    m.fast = Some(Box::new(FastCore::new()));
    let stop = m.run(1_000_000_000);
    Some((stop, String::from_utf8_lossy(&m.dcload.console).into_owned()))
}

/// `hil/tests/arm_strb`: the sound CPU's byte stores reach the byte they address and keep
/// the other (a word at 0 and at 0x7777 first), stores at bytes 2 and 3 do nothing, byte
/// loads read the addressed byte (0 at bytes 2, 3).
#[test]
fn sound_cpu_byte_stores_hit_their_byte_as_on_the_console() {
    let Some(out) = run("arm_strb") else { return };
    let want = hw("arm_strb.txt");
    let pick = |s: &str| -> Vec<String> { s.lines().filter(|l| l.starts_with("B ") || l.starts_with("D ") || l.starts_with("L ")).map(str::to_string).collect() };
    assert_eq!(pick(&out), pick(&want));
}

/// `hil/tests/g2_starve`: with every sound RAM window booked (64 slots playing, the DSP
/// reading on all 64 odd steps) an SH-4 read of sound RAM never returns, G2's TR timeout
/// notwithstanding, and the console locks up. The model must too, after printing what the
/// console printed (its read times aside: the SH-4 does not wait for windows here).
#[test]
fn a_starved_sound_ram_read_locks_up_as_on_the_console() {
    let Some((stop, out)) = run_to_stop("g2_starve") else { return };
    assert!(matches!(stop, Stop::LockedUp(_)), "{stop:?}");
    let shape = |s: &str| -> Vec<String> {
        s.lines().filter(|l| l.len() > 2 && "KAMT".contains(&l[..1]) && l.as_bytes()[1] == b' ').map(|l| if l.starts_with("A ") { l.split(' ').take(2).collect::<Vec<_>>().join(" ") } else { l.to_string() }).collect()
    };
    assert_eq!(shape(&out), shape(&hw("g2_starve.txt")));
}

/// The mean CPU cycles per sample from `C` lines' timer A overflows (256 samples apart).
fn cycles_per_sample(out: &str) -> f64 {
    let t: Vec<u64> = lines(out, "C 6 ").iter().map(|l| l.split(' ').nth(2).unwrap().parse().unwrap()).collect();
    assert!(t.len() > 40, "{} timer A overflows", t.len());
    let span = (t[t.len() - 1].wrapping_sub(t[0])) & 0xFFFF_FFFF;
    span as f64 / (256.0 * (t.len() - 1) as f64)
}

#[test]
fn aica_regs_elf_matches_the_console() {
    let Some(out) = run("aica_regs") else { return };
    let console = hw("aica_regs.txt");
    // SCIEB (0x289C) holds what the boot ROM left on the console.
    let keep = |v: Vec<String>| v.into_iter().filter(|l| !l.starts_with("S 289c") && !l.starts_with("W 289c")).collect::<Vec<_>>();
    for p in ["S ", "W ", "M "] {
        assert_eq!(keep(lines(&out, p)), keep(lines(&console, p)), "{p}lines");
    }
    // The DSP block, MIXS left out.
    let dsp = |s: &str| lines(s, "D ").into_iter().filter(|l| !("D 4500".."D 4580").contains(&&l[..6])).collect::<Vec<_>>();
    assert_eq!(dsp(&out), dsp(&console));
    let (emu, hw) = (cycles_per_sample(&out), cycles_per_sample(&console));
    assert!((emu - hw).abs() < 0.05, "cycles per sample: {emu} here, {hw} on the console");
}

#[test]
fn aica_raw_elf_matches_the_console() {
    let Some(out) = run("aica_raw") else { return };
    // Which write a read right behind n writes sees: the same, or one apart.
    let seen = |s: &str| -> HashMap<(String, u32, u32), i64> {
        lines(s, "W ")
            .iter()
            .filter(|l| !l.starts_with("W done"))
            .map(|l| {
                let f: Vec<&str> = l.split(' ').collect();
                let (n, rep): (u32, u32) = (f[2].parse().unwrap(), f[3].parse().unwrap());
                let base = 0x100 * (n + 20 * rep);
                let v = u32::from_str_radix(f[5], 16).unwrap();
                let i = match f[1] {
                    "ram" => (v == u32::from_str_radix(f[4], 16).unwrap()) as i64,
                    // Register reads carry other data in their upper half (not modelled).
                    "reg" => (0..n).find(|i| (base + 8 * i) & 0x1FF8 == v & 0xFFFF).map_or(-1, |i| i as i64),
                    _ => v as i64 - base as i64,
                };
                ((f[1].to_string(), n, rep), i)
            })
            .collect()
    };
    let (emu, hw) = (seen(&out), seen(&hw("aica_raw.txt")));
    assert_eq!(emu.len(), 120);
    for (k, h) in &hw {
        let e = emu[k];
        assert!((e - h).abs() <= 1, "{k:?}: write {e} here, {h} on the console");
    }
}

#[test]
fn aica_fifo_elf_matches_the_console() {
    let Some(out) = run("aica_fifo") else { return };
    // For each (target, n): the cycle after SB_FFST bit 4 and bit 0 were last seen set.
    let clears = |s: &str| -> HashMap<(String, u32), Vec<(u64, u64)>> {
        let mut m: HashMap<_, Vec<_>> = HashMap::new();
        for l in lines(s, "E ").iter().filter(|l| !l.starts_with("E done")) {
            let f: Vec<&str> = l.split(' ').collect();
            let ed: Vec<(u64, u32)> = f[4..]
                .iter()
                .map(|x| {
                    let (c, v) = x.split_once(':').unwrap();
                    (c.parse().unwrap(), u32::from_str_radix(v, 16).unwrap())
                })
                .collect();
            let last = |bit: u32| {
                (0..ed.len()).filter(|&i| ed[i].1 & bit != 0).last().map_or(0, |i| ed.get(i + 1).map_or(ed[i].0, |e| e.0))
            };
            m.entry((f[1].to_string(), f[2].parse().unwrap())).or_default().push((last(0x10), last(0x01)));
        }
        m
    };
    let console = hw("aica_fifo.txt");
    let (emu, hw) = (clears(&out), clears(&console));
    for ((t, n), h) in &hw {
        if *n < 4 {
            continue; // a few writes: within the console's own scatter of tens of cycles
        }
        // The mean over the console's three runs, of those that saw the bit set.
        let mean = |f: fn(&(u64, u64)) -> u64| {
            let v: Vec<u64> = h.iter().map(f).filter(|&x| x > 0).collect();
            v.iter().sum::<u64>() / v.len().max(1) as u64
        };
        let (g2, aica) = (mean(|x| x.0), mean(|x| x.1));
        let (eg, ea) = emu[&(t.clone(), *n)][0];
        // The emulated CPU issues the writes about 40 cycles later than the console's
        // (the SH-4 bus model charges each G2 write 24 cycles; the console issues its first
        // five about 13 apart), and the write path's fit is good to about 25 cycles rms.
        let tol = |x: u64| 80.max(x * 8 / 100);
        assert!(eg.abs_diff(g2) <= tol(g2) && ea.abs_diff(aica) <= tol(aica), "{t} x{n}: G2 FIFO empty {eg}, AICA buffer {ea} here; {g2}, {aica} on the console");
    }
    // A read right behind n writes: within 60 cycles of one of the console's two runs.
    let reads = |s: &str| -> HashMap<String, Vec<u64>> {
        let mut m: HashMap<String, Vec<u64>> = HashMap::new();
        for l in lines(s, "R ") {
            let f: Vec<&str> = l.split(' ').collect();
            m.entry(format!("{} {}", f[1], f[2])).or_default().push(f[3].parse().unwrap());
        }
        m
    };
    let (er, hr) = (reads(&out), reads(&console));
    for (k, h) in &hr {
        let e = er[k][0];
        assert!(h.iter().any(|&c| e.abs_diff(c) <= 60), "read behind {k} writes: {e} cycles here, {h:?} on the console");
    }
}

/// Cycles from a write to `ISTEXT` bit 1 following, (what, try) → cycles, from `L` lines.
fn line_times(s: &str) -> HashMap<(String, u32), u64> {
    lines(s, "L ")
        .iter()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            Some(((f.get(1)?.to_string(), f.get(2)?.parse().ok()?), f.get(3)?.parse().ok()?))
        })
        .collect()
}

#[test]
fn aica_bus_line_follows_as_on_the_console() {
    let Some(out) = run("aica_bus") else { return };
    let (emu, hw) = (line_times(&out), line_times(&hw("aica_bus.txt")));
    assert!(!hw.is_empty() && emu.len() == hw.len(), "{} L lines here, {} on the console", emu.len(), hw.len());
    for (k, h) in &hw {
        let e = emu[k];
        match k.0.as_str() {
            // Until the next sample raises the bit: anywhere in a sample, by the phase.
            "sample-enable" => continue,
            // From a clear until the next sample raises it again: the write's excess makes
            // that shorter here.
            "sample-again" => assert!(e.abs_diff(*h) <= 70, "{k:?}: {e} cycles here, {h} on the console"),
            // The console: 181-227 cycles; here the write's excess on top.
            _ => assert!(e >= *h && e <= h + 70, "{k:?}: ISTEXT followed after {e} cycles here, {h} on the console"),
        }
    }
}

#[test]
fn aica_line_rises_and_falls_as_on_the_console() {
    let Some(out) = run("aica_line") else { return };
    // (k, rise, fall) per U line.
    let parse = |s: &str| -> Vec<(u32, f64, f64)> {
        lines(s, "U ")
            .iter()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(' ').collect();
                Some((f.get(1)?.parse().ok()?, f.get(3)?.parse().ok()?, f.get(4)?.parse().ok()?))
            })
            .collect()
    };
    let (emu, hw) = (parse(&out), parse(&hw("aica_line.txt")));
    assert_eq!(emu.len(), hw.len());
    let mean = |v: &[(u32, f64, f64)], f: fn(&(u32, f64, f64)) -> f64| v.iter().map(f).sum::<f64>() / v.len() as f64;
    let (fe, fh) = (mean(&emu, |x| x.2), mean(&hw, |x| x.2));
    // The fall: an SH-4 write to MCIRE, the line's delay; the write's excess on top here.
    assert!((0.0..60.0).contains(&(fe - fh)), "fall: {fe:.0} cycles here, {fh:.0} on the console");
    // The rise: the SH-4's ARMRST write, the CPU's release and k NOPs, MCIPD, the line's
    // delay: the same excess, and the NOPs' 8 clocks each.
    for k in 0..8 {
        let at = |v: &[(u32, f64, f64)]| {
            let r: Vec<_> = v.iter().filter(|x| x.0 == k).cloned().collect();
            mean(&r, |x| x.1)
        };
        let (e, h) = (at(&emu), at(&hw));
        assert!((e - h - (fe - fh)).abs() < 50.0, "rise after {k} NOPs: {e:.0} cycles here, {h:.0} on the console");
    }
}

/// `hil/tests/aica_timer`: one prescaler for the three timers, counting samples from
/// power-on, restarted by nothing the probe tried. The console's sample count at the
/// start is not this one's, so only counts taken from a timer's own overflow are compared
/// (whole samples, rounded): the `N` lines after the first, the `G` and `H` lines. Where an
/// `A` test starts depends on how long the last one's printf and sync took, which moves it
/// a sample either way on the console too: those are checked for the shape alone, an
/// overflow at the next count (within 2^TxCTL samples) rather than 2^TxCTL after the write.
#[test]
fn aica_timers_count_as_on_the_console() {
    let Some(out) = run("aica_timer") else { return };
    let console = hw("aica_timer.txt");
    let period = |s: &str| {
        let t: Vec<u64> = lines(s, "E ").iter().map(|l| l.split(' ').nth(2).unwrap().parse().unwrap()).collect();
        (t[63].wrapping_sub(t[0]) & 0xFFFF_FFFF) as f64 / 63.0
    };
    let samples = |c: u64, p: f64| (c as f64 / p).round() as i64;
    let f = |l: &str| l.split(' ').map(String::from).collect::<Vec<_>>();
    let digest = |s: &str| -> Vec<String> {
        let p = period(s);
        let mut v = Vec::new();
        for ctl in [0u32, 1, 2, 3, 5] {
            let d: Vec<i64> = lines(s, &format!("A {ctl} ")).iter().map(|l| samples(f(l)[4].parse().unwrap(), p)).collect();
            let (lo, hi) = (*d.iter().min().unwrap(), *d.iter().max().unwrap());
            v.push(format!("A {ctl} within {}", lo >= 1 && hi <= 1 << ctl));
            v.push(format!("A {ctl} varies {}", ctl >= 2 && hi - lo >= (1 << ctl) / 4));
        }
        for l in lines(s, "N ").into_iter().skip(1) {
            let x = f(&l);
            v.push(format!("N {} {} {}", x[1], x[2], samples(x[3].parse().unwrap(), p)));
        }
        for l in lines(s, "G ") {
            let x = f(&l);
            let t: Vec<u64> = x[2..5].iter().map(|s| s.parse().unwrap()).collect();
            v.push(format!("G {} {} {}", x[1], samples(t[1].wrapping_sub(t[0]) & 0xFFFF_FFFF, p), samples(t[2].wrapping_sub(t[0]) & 0xFFFF_FFFF, p)));
        }
        for l in lines(s, "H ") {
            let x = f(&l);
            let t: Vec<u64> = x[3..5].iter().map(|s| s.parse().unwrap()).collect();
            v.push(format!("H {} {} {}", x[1], x[2], samples(t[1].wrapping_sub(t[0]) & 0xFFFF_FFFF, p)));
        }
        v
    };
    let (pe, ph) = (period(&out), period(&console));
    assert!((pe - ph).abs() < 1.0, "cycles per sample: {pe} here, {ph} on the console");
    let (emu, hw) = (digest(&out), digest(&console));
    assert_eq!(emu.len(), hw.len());
    let diff: Vec<_> = emu.iter().zip(&hw).filter(|(e, h)| e != h).collect();
    assert!(diff.is_empty(), "{} of {} differ (here, console): {diff:?}", diff.len(), emu.len());
}

/// `hil/tests/aica_dma`: the AICA's own DMA. What it moves (X, C, W lines) exactly; when it
/// ends (Y, P: means within 40 cycles) and when SH-4 accesses made meanwhile end (R, V, O:
/// each within 100, the spread of the write path's phase against the sample clock; writes
/// within the write path's known excess), with `SB_ISTERR`'s timeout bit.
///
/// Left out: what a read cut off by the timeout returns (what was last on the G2 bus, not
/// modelled), COEF read while the DMA writes COEF (0xFFF8 on the console), the `Z` lines
/// (a DMA from registers no one drives reads what was last on the register bus, not
/// modelled), the polled `Q` lines and the `X` and `W` cycle counts (polling and interrupts),
/// and the `S` line (DDIR as the last program left it).
#[test]
fn aica_dma_moves_and_holds_reads_as_on_the_console() {
    let Some(out) = run("aica_dma") else { return };
    let console = hw("aica_dma.txt");
    let f = |l: &str| l.split(' ').map(String::from).collect::<Vec<_>>();
    // What moved.
    let moved = |s: &str| -> Vec<String> {
        let mut v = Vec::new();
        for l in lines(s, "X ") {
            let x = f(&l);
            v.push(format!("{} {} {} {} {}", x[1], x[2], x[3], x[5], x[7..].join(" ")));
        }
        v.extend(lines(s, "C "));
        v.extend(lines(s, "W top"));
        v.extend(lines(s, "W dlg0").iter().map(|l| f(l)[3..].join(" ")));
        v
    };
    assert_eq!(moved(&out), moved(&console));
    // When it ends.
    let mean = |s: &str, p: &str, key: &str, col: usize| {
        let v: Vec<f64> = lines(s, p).iter().map(|l| f(l)).filter(|x| x[1] == key).map(|x| x[col].parse().unwrap()).collect();
        assert!(!v.is_empty(), "{p}{key}");
        v.iter().sum::<f64>() / v.len() as f64
    };
    for n in ["1", "2", "4", "8", "16", "32", "64", "128"] {
        let (e, h) = (mean(&out, "Y ", n, 3), mean(&console, "Y ", n, 3));
        assert!((e - h).abs() < 40.0, "{n} words: the end seen {e:.0} cycles on here, {h:.0} on the console");
    }
    for n in ["1", "8", "64"] {
        let (e, h) = (mean(&out, "P ", n, 4), mean(&console, "P ", n, 4));
        assert!((e - h).abs() < 40.0, "{n} words over the sample's phases: {e:.0} cycles here, {h:.0} on the console");
    }
    // Accesses meanwhile: (kind, its key, done, value, error bits).
    let accesses = |s: &str| -> HashMap<String, (i64, String, String)> {
        let mut m = HashMap::new();
        for l in lines(s, "R ") {
            let x = f(&l);
            m.insert(format!("R {} {}", x[1], x[2]), (x[4].parse().unwrap(), x[5].clone(), String::new()));
        }
        for l in lines(s, "V ") {
            let x = f(&l);
            m.insert(format!("V {} {} {}", x[1], x[2], x[3]), (x[5].parse().unwrap(), x[6].clone(), String::new()));
        }
        for l in lines(s, "O ").into_iter().filter(|l| !l.starts_with("O was")) {
            let x = f(&l);
            m.insert(format!("O {} {} {}", x[1], x[2], x[3]), (x[5].parse().unwrap(), x[6].clone(), x[7].clone()));
        }
        m
    };
    let (emu, hw) = (accesses(&out), accesses(&console));
    assert_eq!(emu.len(), hw.len());
    let mut bad = Vec::new();
    for (k, (he, hv, herr)) in &hw {
        let (ee, ev, eerr) = &emu[k];
        let d = ee - he;
        let write = k.starts_with("R 2") || k.starts_with("R 3");
        // (Reads: 110. R 0 5850 is +96 with the SPG as it was before 2026-12-06 and +102
        // since SPG_STATUS has the console's sync bits: KOS's waits poll it, which moves
        // the program against the sound clock a little.)
        if !(if write { (-10..=120).contains(&d) } else { d.abs() <= 110 }) {
            bad.push(format!("{k}: done {d:+} cycles from the console's"));
        }
        if herr != eerr {
            bad.push(format!("{k}: SB_ISTERR {eerr} here, {herr} on the console"));
        }
        // Timed out (O with the bit, R reads of sound RAM under the boot ROM's timeout):
        // the console's value is bus residue.
        let cut = herr == "08000000" || (k.starts_with("R 1") && *hv != "13572468");
        let coef = k.starts_with("V 3000 ");
        if !cut && !coef && hv != ev {
            bad.push(format!("{k}: read {ev} here, {hv} on the console"));
        }
    }
    bad.sort();
    assert!(bad.is_empty(), "{} of {}:\n{}", bad.len(), hw.len(), bad.join("\n"));
}

/// `hil/tests/slot_trace`: a slot's output (MIXS0), CA and envelope word, sample by sample
/// after a key on, as the console showed them, for every experiment the model covers:
/// 16- and 8-bit PCM and ADPCM at several pitches, TL and IMXL (all values), attenuation and
/// filter switched off (LPOFF, VOFF). Left out until they are modelled: the experiments
/// with the filter on (the console's filter rings and inverts), the one whose attack is not
/// instant (OCT -3 slows AR 31), and the first sample's envelope word (LP and the level
/// there are what the last experiment's release left).
#[test]
fn slots_play_as_on_the_console() {
    trace_matches("slot_trace", |n| !(n.starts_with("filter") || n == "const 4000" || n == "const 4000 VOFF"));
}

/// `hil/tests/slot_adpcm`: ADPCM at loop points and ends, ADPCM's pitch, and noise.
#[test]
fn adpcm_loops_play_as_on_the_console() {
    // Left out: noise (its generator's phase on the console is unknown:
    // `slot_noise_is_the_console_s_lfsr`), and ADPCM over 4 samples a step (OCT 2 FNS 80,
    // OCT 3: out of the manual's range; the decoder garbles or stops, not modelled).
    trace_matches("slot_adpcm", |n| !(n.starts_with("noise") || n == "adpcm OCT 2 FNS 80" || n == "adpcm OCT 3"));
}

/// `hil/tests/slot_adpcm`'s noise experiments: for each, some state of the model's noise
/// generator gives every MIXS0 value the console logged (the probe's slot plays noise as
/// 16-bit, 8-bit and ADPCM data, and at OCT 1).
#[test]
fn slot_noise_is_the_console_s_lfsr() {
    use accucast_core::aica::slot::Slots;
    let console = hw("slot_adpcm.txt");
    let mut names = HashMap::new();
    let mut logs: HashMap<String, Vec<i32>> = HashMap::new();
    for l in console.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        match f[0] {
            "E" => {
                names.insert(f[1].to_string(), f[2..].join(" "));
            }
            "X" => {
                let m = u32::from_str_radix(f[3], 16).unwrap();
                logs.entry(f[1].to_string()).or_default().push(((m >> 16) as i16 as i32) << 4 | (m & 0xF) as i32);
            }
            _ => {}
        }
    }
    let mut tried = 0;
    for (e, name) in &names {
        if !name.starts_with("noise") {
            continue;
        }
        tried += 1;
        let obs = &logs[e];
        let pcms = name.split("PCMS ").nth(1).unwrap().split(' ').next().unwrap().parse::<u16>().unwrap();
        let mut regs = vec![0u16; 0x8000 / 4];
        let slot = [0x0602 | pcms << 7, 0, 0, 0x0FFF, 0x001F, 0x0F1F, if name.contains("OCT 1") { 0x0800 } else { 0 }, 0, 0x00F0, 0, 0x0064, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F];
        regs[..slot.len()].copy_from_slice(&slot);
        let ram = vec![0u8; 2 << 20];
        let fits = |state: u32| -> bool {
            (0..4).any(|d| {
                let mut s = Slots::default();
                s.noise = state;
                let mut refused = Vec::new();
                let mut r = regs.clone();
                r[0] |= 0xC000;
                s.key_execute(&r);
                (0..d).for_each(|i| {
                    s.edge(i, &regs, &ram, &mut refused);
                });
                obs.iter().enumerate().all(|(i, &v)| s.edge(d + i as u64, &regs, &ram, &mut refused)[0] == v)
            })
        };
        assert!((1..1u32 << 17).any(fits), "no noise state gives experiment {e} ({name})");
    }
    assert_eq!(tried, 4);
}

/// A slot_trace-style probe run here against its capture: every `X` line of the
/// experiments `modelled` names (EG left out at sample 0), and the `S` lines.
///
/// The envelope steps on even samples of the chip's count from power-on, which on the
/// console stood where the time before the program left it: the probe sees that phase only
/// as an envelope one step early or late (`slot_trace` experiment 19, OCT -3, the one whose
/// envelope steps slowly enough to show it). So the probe runs at both phases, and one of
/// them must give every line.
fn trace_matches(probe: &str, modelled: impl Fn(&str) -> bool) {
    let mut tries = Vec::new();
    for power_on in [0, 1] {
        let Some(out) = run_from(probe, power_on) else { return };
        match trace_diff(probe, &out, &modelled) {
            None => return,
            Some(why) => tries.push(format!("count from {power_on} at power-on: {why}")),
        }
    }
    panic!("{}", tries.join("\n\n"));
}

/// What differs between a run's trace and the console's, if anything.
fn trace_diff(probe: &str, out: &str, modelled: &impl Fn(&str) -> bool) -> Option<String> {
    let console = hw(&format!("{probe}.txt"));
    let names: HashMap<String, String> = lines(&console, "E ")
        .iter()
        .map(|l| {
            let mut f = l.splitn(3, ' ').skip(1);
            (f.next().unwrap().to_string(), f.next().unwrap_or("").to_string())
        })
        .collect();
    let modelled = |e: &str| modelled(&names[e]);
    let keep = |s: &str| -> Vec<String> {
        let mut v = Vec::new();
        for l in lines(s, "X ") {
            let f: Vec<&str> = l.split(' ').collect();
            if !modelled(f[1]) {
                continue;
            }
            let eg = if f[2] == "0" { "-" } else { f[5] };
            v.push(format!("{} {} {} {} {}", f[1], f[2], f[3], f[4], eg));
        }
        v.extend(lines(s, "S "));
        v
    };
    let (emu, hw) = (keep(out), keep(&console));
    if emu.len() != hw.len() {
        return Some(format!("{} lines here, {} on the console", emu.len(), hw.len()));
    }
    let bad: Vec<_> = emu.iter().zip(&hw).filter(|(e, h)| e != h).map(|(e, h)| format!("here {e}, console {h}")).collect();
    if std::env::var("TRACE_DEBUG").is_ok() {
        for b in &bad {
            eprintln!("{b}");
        }
    }
    (!bad.is_empty()).then(|| format!("{} of {} differ:\n{}", bad.len(), hw.len(), bad[..bad.len().min(20)].join("\n")))
}

/// `hil/tests/slot_eg`: the envelope, sample by sample after a key on, for every rate as
/// attack, decay 1, decay 2 and release, KRS, OCT, FNS bit 9, DL, LPSLNK and key offs.
/// The console's runs place the chip's sample count only mod 128 (timer A overflowed at
/// the `A` line's sample), so each experiment runs on the model (`aica::slot::Slots`, from
/// its printed register words) at that phase, with the count's higher bits the first that
/// fit, and must give every envelope word the console logged (LP left out: the probe's
/// reads clear it).
#[test]
fn slot_envelopes_step_as_on_the_console() {
    use accucast_core::aica::slot::Slots;
    let console = hw("slot_eg.txt");
    let mut names = HashMap::new();
    let mut words = HashMap::new();
    let mut traces = HashMap::new();
    let mut overflow = HashMap::new();
    for l in console.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        match f[0] {
            "E" => {
                names.insert(f[1].to_string(), f[2..].join(" "));
            }
            "R" => {
                let w = |i: usize| u16::from_str_radix(f[i], 16).unwrap();
                words.insert(f[1].to_string(), (w(2), w(3), w(4), f[5].parse::<i64>().unwrap()));
            }
            "A" => {
                overflow.insert(f[1].to_string(), f[2].parse::<u64>().unwrap());
            }
            "D" => {
                // The word at 0, then <samples>:<change> (hex, signed), *<count> repeating.
                let mut v = vec![(0u64, u32::from_str_radix(f[2], 16).unwrap())];
                for tok in &f[3..] {
                    let (step, n) = tok.split_once('*').map_or((*tok, 1), |(s, n)| (s, n.parse().unwrap()));
                    let (di, dl) = step.split_once(':').unwrap();
                    let di = u64::from_str_radix(di, 16).unwrap();
                    let dl = if let Some(m) = dl.strip_prefix('-') { -i64::from_str_radix(m, 16).unwrap() } else { i64::from_str_radix(dl, 16).unwrap() };
                    for _ in 0..n {
                        let (i, w) = *v.last().unwrap();
                        v.push((i + di, (w as i64 + dl) as u32));
                    }
                }
                traces.insert(f[1].to_string(), v);
            }
            _ => {}
        }
    }
    assert!(traces.len() > 100, "{} traces", traces.len());
    // The model's words for log samples 1..n: key on during sample n0, log sample i is the
    // edge of n0 + 1 + i, the key off (if any) written in log sample k's.
    let run = |w: (u16, u16, u16, i64), lsa: u16, n0: u64, n: u64| -> Vec<u32> {
        let mut regs = vec![0u16; 0x8000 / 4];
        let slot = [0x0202, 0, lsa, 0x0FFF, w.0, w.1, w.2, 0, 0x00F0, 0, 0x0064, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F];
        regs[..slot.len()].copy_from_slice(&slot);
        let mut ram = vec![0u8; 2 << 20];
        for i in 0..0x2000 {
            ram[0x20000 + 2 * i..0x20002 + 2 * i].copy_from_slice(&0x4000u16.to_le_bytes());
        }
        let mut s = Slots::default();
        let mut refused = Vec::new();
        regs[0] = 0xC202;
        s.key_execute(&regs);
        regs[0] = 0x0202;
        let mut out = Vec::new();
        for i in 0..n {
            s.edge(n0 + 1 + i, &regs, &ram, &mut refused);
            out.push((s.slot[0].shown[0].1 & 0x7FFF) as u32);
            if w.3 >= 0 && i == w.3 as u64 {
                regs[0] = 0x8202;
                s.key_execute(&regs);
                regs[0] = 0x0202;
            }
        }
        out
    };
    let changes = |v: &[(u64, u32)]| -> Vec<(u64, u32)> {
        let mut o: Vec<(u64, u32)> = Vec::new();
        for &(i, w) in v {
            if i >= 1 && o.last().is_none_or(|l| l.1 != w) {
                o.push((i, w));
            }
        }
        o
    };
    let mut bad = Vec::new();
    for (e, t) in &traces {
        let (Some(&w), Some(&a)) = (words.get(e), overflow.get(e)) else { continue };
        let name = &names[e];
        let lsa = name.split_once("LSA ").map_or(0, |(_, r)| r.split(' ').next().unwrap().parse().unwrap());
        let obs = changes(&t.iter().map(|&(i, w)| (i, w & 0x7FFF)).collect::<Vec<_>>());
        let n = obs.last().map_or(2, |l| l.0 + 1);
        // n0 + 1 + i = i - a (mod 128): n0 = 127 - a (mod 128).
        let base = (127 + 128 * 1024 - a) % 128;
        let fits = (0..512u64).any(|k| {
            let sim = run(w, lsa, base + 128 * (k + 64), n);
            changes(&sim.iter().enumerate().map(|(i, &w)| (i as u64, w)).collect::<Vec<_>>()) == obs
        });
        if !fits {
            if std::env::var("EG_DEBUG").is_ok() {
                let sim = run(w, lsa, base + 128 * 64, n);
                let sim = changes(&sim.iter().enumerate().map(|(i, &w)| (i as u64, w)).collect::<Vec<_>>());
                let at = sim.iter().zip(&obs).position(|(a, b)| a != b).unwrap_or(sim.len().min(obs.len()));
                let lo = at.saturating_sub(2);
                eprintln!("{e} {name}\n  console {:x?}\n  model   {:x?}", &obs[lo..(at + 4).min(obs.len())], &sim[lo..(at + 4).min(sim.len())]);
            }
            bad.push(format!("{e} {name}"));
        }
    }
    bad.sort();
    assert!(bad.is_empty(), "{} of {} do not fit:\n{}", bad.len(), traces.len(), bad.join("\n"));
}

/// `hil/tests/slot_filter`: MIXS0 after a key on, the filter alone (VOFF, FLV0-4 equal),
/// for impulses and steps of 0x4000 across FLV and Q. The model's filter is APPROXIMATE
/// (`aica::slot::Filter`), so this holds it to the error it has now, as a share of the
/// response's peak: a guard against regressions, not a match.
#[test]
fn slot_filter_is_near_the_console() {
    use accucast_core::aica::slot::Slots;
    let console = hw("slot_filter.txt");
    let mut worst: Vec<(f64, String)> = Vec::new();
    for l in console.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        if f[0] != "F" || f[2] == "rand16" {
            continue;
        }
        let flv = u16::from_str_radix(f[3], 16).unwrap();
        let q = u16::from_str_radix(f[4], 16).unwrap();
        let obs: Vec<i64> = f[5..]
            .iter()
            .map(|v| if let Some(m) = v.strip_prefix('-') { -i64::from_str_radix(m, 16).unwrap() } else { i64::from_str_radix(v, 16).unwrap() })
            .collect();
        let mut regs = vec![0u16; 0x8000 / 4];
        let slot = [0x0202, 0, 0, 0x0FFF, 0x001F, 0x0F1F, 0, 0, 0x00F0, 0, 0x0040 | q, flv, flv, flv, flv, flv, 0x1F1F, 0x1F1F];
        regs[..slot.len()].copy_from_slice(&slot);
        let mut ram = vec![0u8; 2 << 20];
        for i in 0..0x1000 {
            let v: u16 = if f[2] == "const16" || i == 0 { 0x4000 } else { 0 };
            ram[0x20000 + 2 * i..0x20002 + 2 * i].copy_from_slice(&v.to_le_bytes());
        }
        let mut s = Slots::default();
        let mut refused = Vec::new();
        regs[0] = 0xC202;
        s.key_execute(&regs);
        regs[0] = 0x0202;
        let sim: Vec<i64> = (0..obs.len() as u64 + 4).map(|i| s.edge(1000 + i, &regs, &ram, &mut refused)[0] as i64).collect();
        // The key on's first output against the console's first big one.
        let at = |v: &[i64]| v.iter().position(|x| x.abs() > 0x40).unwrap_or(0);
        let (a, b) = (at(&obs), at(&sim));
        let peak = obs.iter().map(|v| v.abs()).max().unwrap().max(1) as f64;
        let n = (obs.len() - a).min(sim.len() - b);
        let err = (0..n).map(|i| (obs[a + i] - sim[b + i]).abs()).max().unwrap_or(0) as f64 / peak;
        worst.push((err, format!("{} flv {flv:x} q {q}", f[2])));
    }
    worst.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    if std::env::var("FILTER_DEBUG").is_ok() {
        for (e, n) in &worst {
            eprintln!("{e:.4} {n}");
        }
    }
    assert!(worst.len() > 60, "{} experiments", worst.len());
    assert!(worst[0].0 < LIMIT, "worst {:.4}: {}", worst[0].0, worst[0].1);
}
const LIMIT: f64 = 0.04;

/// `hil/tests/slot_lfo`: MIXS0 each sample with the amplitude LFO on a constant (every
/// waveform, depth and LFOF, TL, LFORE held, LFOF changed under a running countdown) and
/// the pitch LFO on a slope (the position to 1/64 of a sample). The LFO runs free, so for
/// each experiment some phase and countdown (for noise: some state of the noise generator)
/// must give every value the console logged.
#[test]
fn slot_lfo_runs_as_on_the_console() {
    use accucast_core::aica::slot::{Lfo, Slots};
    let console = hw("slot_lfo.txt");
    let h = |t: &str| if let Some(m) = t.strip_prefix('-') { -i64::from_str_radix(m, 16).unwrap() } else { i64::from_str_radix(t, 16).unwrap() };
    let mut names = HashMap::new();
    let mut words = HashMap::new();
    let mut changes: HashMap<String, Vec<(u64, i64)>> = HashMap::new();
    let mut last = HashMap::new();
    for l in console.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        match f[0] {
            "E" => {
                names.insert(f[1].to_string(), f[2..].join(" "));
            }
            "R" => {
                words.insert(f[1].to_string(), (u16::from_str_radix(f[2], 16).unwrap(), u16::from_str_radix(f[3], 16).unwrap()));
            }
            "D" => {
                // The value at 0, then <samples>:<change> (hex, signed), *<count> repeating.
                let mut v = vec![(0u64, h(f[2]))];
                for tok in &f[3..] {
                    let (step, n) = tok.split_once('*').map_or((*tok, 1), |(s, n)| (s, n.parse().unwrap()));
                    let (di, dl) = step.split_once(':').unwrap();
                    for _ in 0..n {
                        let (i, x) = *v.last().unwrap();
                        v.push((i + u64::from_str_radix(di, 16).unwrap(), x + h(dl)));
                    }
                }
                changes.insert(f[1].to_string(), v);
            }
            "L" => {
                last.insert(f[1].to_string(), f[2].parse::<u64>().unwrap());
            }
            _ => {}
        }
    }
    assert!(names.len() > 40, "{} experiments", names.len());
    let mut bad = Vec::new();
    for (e, name) in &names {
        let (lfo, w18) = words[e];
        let changes = &changes[e];
        let n = last[e] + 1;
        let mut obs = Vec::new();
        let mut j = 0;
        for i in 0..n {
            while j + 1 < changes.len() && changes[j + 1].0 <= i {
                j += 1;
            }
            obs.push(changes[j].1 as i32);
        }
        let pitch = name.starts_with("PLFO") || name.starts_with("BOTH");
        let w28: u16 = if name.contains("TL 10") { 0x1024 } else if name.starts_with("PLFO") { 0x0064 } else { 0x0024 };
        let mut regs = vec![0u16; 0x8000 / 4];
        let slot = [0x0202, 0, 0, if pitch { 0xF0 } else { 0x0FFF }, 0x001F, 0x0F1F, w18, lfo & 0x7FFF, 0x00F0, 0, w28, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F];
        regs[..slot.len()].copy_from_slice(&slot);
        if lfo & 0x8000 != 0 {
            regs[7] = lfo;
        }
        let mut ram = vec![0u8; 2 << 20];
        for i in 0..0x1000usize {
            let v: u16 = if pitch { if i < 0x100 { (0x80 * i as i32 - 0x4000) as u16 } else { 0 } } else { 0x4000 };
            ram[0x20000 + 2 * i..0x20002 + 2 * i].copy_from_slice(&v.to_le_bytes());
        }
        // From the first sample the slot plays (the log's first two are before it).
        let obs = &obs[2..];
        let noise = (lfo >> 3 & 3 == 3 && lfo & 7 != 0) || (lfo >> 8 & 3 == 3 && lfo >> 5 & 7 != 0);
        let step = [1020u32, 892, 764, 636, 508, 444, 380, 316, 252, 220, 188, 156, 124, 108, 92, 76, 60, 52, 44, 36, 28, 24, 20, 16, 12, 10, 8, 6, 4, 3, 2, 1][(lfo >> 10 & 31) as usize];
        let try_one = |phase: u8, count: u16, nz: u32| -> bool {
            let mut s = Slots::default();
            s.noise = nz;
            s.slot[0].lfo = Lfo { phase, count, ..Default::default() };
            let mut refused = Vec::new();
            let mut r = regs.clone();
            r[0] |= 0xC000;
            s.key_execute(&r);
            // The key on is latched at the first edge and plays from the second.
            s.edge(0, &regs, &ram, &mut refused);
            s.edge(1, &regs, &ram, &mut refused);
            obs.iter().enumerate().all(|(i, &v)| s.edge(2 + i as u64, &regs, &ram, &mut refused)[0] == v)
        };
        let fits = if noise {
            (1..1u32 << 17).any(|nz| try_one(0, 0, nz))
        } else {
            let counts = if name.contains("after") || step >= 1000 { 1024 } else { step };
            (0..=255u8).any(|p| (0..counts as u16).any(|c| try_one(p, c, 1)))
        };
        if !fits {
            bad.push(format!("{e} {name}"));
        }
    }
    bad.sort();
    assert!(bad.is_empty(), "{} of {} do not fit:\n{}", bad.len(), names.len(), bad.join("\n"));
}

/// `hil/tests/dsp_fuzz`'s generator (xorshift32; every draw in the probe's order).
struct DspCase {
    mpro: [[u16; 4]; 128],
    coef: [u16; 128],
    madrs: [u16; 64],
    temp: u32,
    mems: [u32; 32],
    fill: u16,
    slot_v: u16,
    isel: usize,
    rbx: u16,
}

fn dsp_case(seed: u32) -> DspCase {
    let mut rng = seed.wrapping_mul(2654435761).wrapping_add(0x9E3779B9);
    if rng == 0 {
        rng = 1;
    }
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };
    let mut c = DspCase { mpro: [[0; 4]; 128], coef: [0; 128], madrs: [0; 64], temp: 0, mems: [0; 32], fill: 0, slot_v: 0, isel: 0, rbx: 0 };
    macro_rules! pick {
        ($n:expr) => {
            next() % $n
        };
    }
    macro_rules! chance {
        ($p:expr) => {
            (pick!(100) < $p) as u32
        };
    }
    let nofl = chance!(30);
    let (mut ew_used, mut iw_used) = (0u32, 0u32);
    for s in 0..128 {
        if chance!(25) == 1 {
            continue;
        }
        let ira = if chance!(55) == 1 { pick!(32) } else if chance!(75) == 1 { 0x20 + pick!(16) } else { 0x30 + pick!(2) };
        let (tra, twt, twa) = (pick!(128), chance!(25), pick!(128));
        let (xsel, ysel, mut iwt, iwa) = (chance!(50), pick!(4), chance!(15), pick!(32));
        let (table, mut mwt, mut mrd, mut ewt, ewa) = (chance!(30), chance!(20), chance!(25), chance!(20), pick!(16));
        let (adrl, frcl, shift, yrl) = (chance!(10), chance!(15), pick!(4), chance!(15));
        let (negb, zero, bsel) = (chance!(50), chance!(30), chance!(50));
        let (masa, adreb, nxadr) = (pick!(64), chance!(30), chance!(20));
        if s & 1 == 0 {
            mwt = 0;
            mrd = 0;
        }
        if ewt == 1 && ew_used >> ewa & 1 == 1 {
            ewt = 0;
        }
        ew_used |= ewt << ewa;
        if iwt == 1 && iw_used >> iwa & 1 == 1 {
            iwt = 0;
        }
        iw_used |= iwt << iwa;
        c.mpro[s] = [
            (tra << 9 | twt << 8 | twa << 1) as u16,
            (xsel << 15 | ysel << 13 | ira << 7 | iwt << 6 | iwa << 1) as u16,
            (table << 15 | mwt << 14 | mrd << 13 | ewt << 12 | ewa << 8 | adrl << 7 | frcl << 6 | shift << 4 | yrl << 3 | negb << 2 | zero << 1 | bsel) as u16,
            (nofl << 15 | masa << 9 | adreb << 8 | nxadr << 7) as u16,
        ];
    }
    c.mpro[120][2] |= 0x00C8;
    c.mpro[121][2] |= 0x2000;
    c.mpro[123][2] |= 0x2000;
    for i in 0..128 {
        c.coef[i] = (pick!(0x2000) << 3) as u16;
    }
    for i in 0..64 {
        c.madrs[i] = next() as u16;
    }
    c.temp = next() & 0xFF_FFFF;
    for i in 0..32 {
        c.mems[i] = next() & 0xFF_FFFF;
    }
    c.fill = next() as u16;
    c.slot_v = next() as u16;
    c.isel = pick!(16) as usize;
    let rbl = pick!(2);
    c.rbx = (rbl << 13 | (0x200 + 4 * pick!(16))) as u16;
    c
}

/// A `dsp_fuzz` case run on the model (`aica::dsp`) for 900 ms: EFREG0-15 and MEMS0-31 as
/// the probe prints them, and whether they hold for a turn of the largest ring (16384
/// samples: slow drifts look still over the probe's 50 ms); from the case's start or
/// (scrambled) with distinct TEMP entries and random internal registers.
fn dsp_run(c: &DspCase, seed: u32, scrambled: bool) -> (String, bool) {
    use accucast_core::aica::dsp::Dsp;
        let mut regs = vec![0u16; 0x8000 / 4];
        let mut ram = vec![0u8; 2 << 20];
        let mut r = seed ^ 0x5A5A_5A5A;
        let mut rnd = move || {
            r ^= r << 13;
            r ^= r >> 17;
            r ^= r << 5;
            r
        };
        for s in 0..128 {
            for k in 0..4 {
                regs[(0x3400 + 16 * s + 4 * k) / 4] = c.mpro[s][k];
            }
            regs[(0x3000 + 4 * s) / 4] = c.coef[s];
            let t = if scrambled { rnd() & 0xFF_FFFF } else { c.temp };
            regs[(0x4000 + 8 * s) / 4] = (t & 0xFF) as u16;
            regs[(0x4004 + 8 * s) / 4] = (t >> 8) as u16;
        }
        for i in 0..64 {
            regs[(0x3200 + 4 * i) / 4] = c.madrs[i];
        }
        for i in 0..32 {
            regs[(0x4400 + 8 * i) / 4] = (c.mems[i] & 0xFF) as u16;
            regs[(0x4404 + 8 * i) / 4] = (c.mems[i] >> 8) as u16;
        }
        regs[(0x4504 + 8 * c.isel) / 4] = c.slot_v;

        for a in (0x100000..0x140000).step_by(2) {
            ram[a..a + 2].copy_from_slice(&c.fill.to_le_bytes());
        }
        let mut dsp = Dsp::default();
        // Slot 0 plays the case's constant: its fetch lands in the ring-read latch at step 117.
        dsp.fetches[0] = Some(c.slot_v);
        if scrambled {
            let s24 = |v: u32| (v << 8) as i32 >> 8;
            dsp.acc = s24(rnd());
            dsp.sftreg = s24(rnd());
            dsp.frc_reg = (rnd() & 0x1FFF) as i32;
            dsp.y_reg = s24(rnd());
            dsp.adrs_reg = rnd() & 0xFFF;
            dsp.read_latch = s24(rnd());
            dsp.mdec_ct = 1 + rnd() % 8192;
        }
        let snap = |regs: &[u16]| -> String {
            let mut s = String::new();
            for i in 0..16 {
                s += &format!("{:04x}", regs[(0x4580 + 4 * i) / 4]);
            }
            for i in 0..32 {
                s += &format!("{:06x}", (regs[(0x4404 + 8 * i) / 4] as u32) << 8 | (regs[(0x4400 + 8 * i) / 4] as u32 & 0xFF));
            }
            s
        };
        for _ in 0..39690 {
            dsp.sample(&mut regs, c.rbx, &mut ram);
        }
        let a = snap(&regs);
        let settled = (0..16384).all(|_| {
            dsp.sample(&mut regs, c.rbx, &mut ram);
            snap(&regs) == a
        });
        (a, settled)
}

/// `hil/tests/dsp_fuzz`: random DSP programs. Those that settle on the model (`aica::dsp`)
/// to one state whatever their start (EFREG and MEMS the same for a ring turn after 900 ms,
/// from the case's start and from distinct TEMP entries and random internal registers)
/// must have settled on the console (the same 50 ms apart) to the same values. Programs
/// that cycle, or keep part of their start (feedback of gain 1), are left out: on the
/// console their start includes the half-loaded program's writes.
#[test]
fn dsp_settles_as_on_the_console() {
    let console = hw("dsp_fuzz.txt");
    let cases: Vec<(String, u32, String)> = console
        .lines()
        .filter(|l| l.starts_with("C "))
        .map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            (f[1].to_string(), f[2].parse().unwrap(), f[3..].join(" "))
        })
        .collect();
    // (settled on the model, agrees): the cases run on threads.
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let results: Vec<(bool, Option<String>)> = std::thread::scope(|sc| {
        let chunks: Vec<_> = cases
            .chunks(cases.len().div_ceil(threads))
            .map(|chunk| {
                sc.spawn(move || {
                    chunk
                        .iter()
                        .map(|(case, seed, there)| {
                            let c = dsp_case(*seed);
                            let (a, sa) = dsp_run(&c, *seed, false);
                            let (b, sb) = dsp_run(&c, *seed, true);
                            if !(sa && sb && a == b) {
                                return (false, None);
                            }
                            let here = format!("S {a}");
                            let bad = (here != *there).then(|| format!("case {case} seed {seed}:\n  here    {here}\n  console {there}"));
                            (true, bad)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        chunks.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let compared = results.iter().filter(|r| r.0).count();
    let bad: Vec<String> = results.into_iter().filter_map(|r| r.1).collect();
    eprintln!("{} cases: {compared} compared, {} cycling or keeping their start", cases.len(), cases.len() - compared);
    assert!(bad.is_empty(), "{} of {} differ:\n{}", bad.len(), cases.len(), bad.join("\n"));
    assert!(compared >= 30, "{compared} compared");
}

/// `hil/tests/dsp_ops2`: one DSP operation per test (`tests.txt`, from `gen.py`), its result
/// shown four ways by a fixed readout after it (EFREG0 bits 23-8, EFREG1 bits 11-0, EFREG2
/// saturated, EFREG3 doubled and saturated) and MEMS0-3. The model (`aica::dsp`) must give
/// every value the console did.
#[test]
fn dsp_operations_match_the_console() {
    // Their results depend on how many samples the probe ran (FRC fed back from the last
    // sample; a TEMP write exactly 127 samples old): redesigned in dsp_ops3.
    let skip = ["MWT1 MRD3 same", "MRD1 MWT1 same step", "TWT5 TRA4", "TWT0 TRA127"];
    dsp_ops_match("dsp_ops2", 4, 600, &[], &skip);
}

/// `hil/tests/dsp_ops3`: as dsp_ops2, for what random programs use and dsp_ops2 does not
/// cover (SHIFT 0-3 writes, ADRL at every SHIFT, ring addressing through MDEC_CT and RBL,
/// one entry written and read in one step), EFREG0-7 shown, after some 900 samples.
#[test]
fn dsp_more_operations_match_the_console() {
    // An MRD in a step with MWT does not read, so this one shows the ring-read latch the test
    // before it left (`pack(0x123456)`): it depends on the order the tests ran in.
    dsp_ops_match("dsp_ops3", 8, 900, &[(60, 8192), (61, 8191), (62, 0)], &["MRD1 MWT1 same step"]);
}

/// A dsp_ops2-style probe's tests run on the model: `efregs` EFREG words shown, `samples`
/// run, MADRS[i] = i but for `madrs`; tests named in `skip` or "RAW ..." left out.
fn dsp_ops_match(probe: &str, efregs: usize, samples: usize, madrs: &[(usize, u16)], skip: &[&str]) {
    use accucast_core::aica::dsp::Dsp;
    let list = std::fs::read_to_string(root().join("hil/tests").join(probe).join("tests.txt")).unwrap();
    let console = hw(&format!("{probe}.txt"));
    let results: HashMap<usize, String> = lines(&console, "R ")
        .iter()
        .map(|l| {
            let (k, rest) = l[2..].split_once(' ').unwrap();
            (k.parse().unwrap(), rest.to_string())
        })
        .collect();
    let mut bad = Vec::new();
    let tests: Vec<&str> = list.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(results.len(), tests.len());
    let mut compared = 0;
    for (k, line) in tests.iter().enumerate() {
        let f: Vec<&str> = line.split(" | ").map(str::trim).collect();
        if skip.contains(&f[0]) || f[0].starts_with("RAW") {
            continue;
        }
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
        let steps: Vec<[u16; 4]> = f[1]
            .split(' ')
            .map(|s| {
                let w: Vec<u16> = s.split('.').map(|x| hex(x) as u16).collect();
                [w[0], w[1], w[2], w[3]]
            })
            .collect();
        let coef: Vec<u16> = f[2].split(' ').map(|c| hex(c) as u16).collect();
        let temp = hex(f[3]);
        let mems: Vec<u32> = f[4].split(' ').map(hex).collect();
        let slot_v: i32 = f[5].parse().unwrap();
        let isel: usize = f[6].parse().unwrap();
        let ring: Vec<u16> = f.get(7).map_or(vec![], |r| r.split(' ').filter(|s| !s.is_empty()).map(|w| hex(w) as u16).collect());
        let mut regs = vec![0u16; 0x8000 / 4];
        let mut ram = vec![0u8; 2 << 20];
        let n = steps.len();
        let readout: [[u16; 4]; 5] = [[0, 0x2000, 0x1071, 0], [0, 0x2000, 0x1201, 0], [0, 0x2000, 0x1311, 0], [0, 0x8F80, 0x0002, 0], [0, 0, 0x1132, 0]];
        for (s, w) in steps.iter().chain(readout.iter()).enumerate() {
            for i in 0..4 {
                regs[(0x3400 + 16 * s + 4 * i) / 4] = w[i];
            }
        }
        for (s, c) in coef.iter().enumerate().take(n) {
            regs[(0x3000 + 4 * s) / 4] = c << 3;
        }
        for i in 0..128 {
            regs[(0x4000 + 8 * i) / 4] = (temp & 0xFF) as u16;
            regs[(0x4004 + 8 * i) / 4] = (temp >> 8) as u16;
        }
        let set_mems = |regs: &mut Vec<u16>, i: usize, v: u32| {
            regs[(0x4400 + 8 * i) / 4] = (v & 0xFF) as u16;
            regs[(0x4404 + 8 * i) / 4] = (v >> 8) as u16;
        };
        for (i, &m) in mems.iter().enumerate() {
            set_mems(&mut regs, i, m);
        }
        set_mems(&mut regs, 31, 0x100000);
        for i in 0..64 {
            regs[(0x3200 + 4 * i) / 4] = i as u16;
        }
        for &(i, v) in madrs {
            regs[(0x3200 + 4 * i) / 4] = v;
        }
        for (i, w) in ring.iter().enumerate() {
            ram[0x100000 + 2 * i..0x100002 + 2 * i].copy_from_slice(&w.to_le_bytes());
        }
        if slot_v != 0 {
            regs[(0x4504 + 8 * isel) / 4] = slot_v as u16;
        }
        let mut dsp = Dsp::default();
        for _ in 0..samples {
            dsp.sample(&mut regs, 0x200, &mut ram);
        }
        let m = |i: usize| (regs[(0x4404 + 8 * i) / 4] as u32) << 8 | (regs[(0x4400 + 8 * i) / 4] as u32 & 0xFF);
        let mut here: Vec<String> = (0..efregs).map(|i| format!("{:04x}", regs[(0x4580 + 4 * i) / 4])).collect();
        here.extend((0..4).map(|i| format!("{:06x}", m(i))));
        let here = here.join(" ");
        compared += 1;
        if here != results[&k] {
            bad.push(format!("{k} {}:\n  here    {here}\n  console {}", f[0], results[&k]));
        }
    }
    assert!(bad.is_empty(), "{} of {compared} differ:\n{}", bad.len(), bad.join("\n"));
}

/// `hil/tests/dsp_ops`: the DSP's float format and multiply, one value at a time. `U`: a ring
/// word as IWT writes it ([`aica::dsp::unpack`]; `N`: with NOFL on the reading step only,
/// which IWT ignores, so unpacked too); `P`: a 24-bit value as MWT writes it
/// ([`aica::dsp::pack`]); `Q`: with NOFL (bits 23-8); `M`: (x * y) >> 12 for a 24-bit x and
/// a 13-bit y, as bits 23-8 and 11-0.
#[test]
fn dsp_float_and_multiply_as_on_the_console() {
    use accucast_core::aica::dsp::{pack, unpack};
    let console = hw("dsp_ops.txt");
    let s24 = |v: u32| (v << 8) as i32 >> 8;
    let mut n = 0;
    for l in console.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        let h = |i: usize| u32::from_str_radix(f[i], 16).unwrap();
        let ok = match f[0] {
            "U" | "N" => unpack(h(1) as u16) as u32 & 0xFF_FFFF == h(2),
            "P" => pack(s24(h(1))) as u32 == h(2),
            "Q" => (s24(h(1)) >> 8) as u32 & 0xFFFF == h(2),
            "M" => {
                let y = (h(2) << 19) as i32 >> 19;
                let acc = (s24(h(1)) as i64 * y as i64) >> 12;
                (acc >> 8) as u32 & 0xFFFF == h(3) && acc as u32 & 0xFFF == h(4)
            }
            _ => continue,
        };
        assert!(ok, "{l}");
        n += 1;
    }
    assert!(n > 5000, "{n} lines");
}

/// `hil/tests/dsp_slice`: `dsp_fuzz` cases traced step by step, by EWTs at the EFREG
/// addresses a program leaves unused (EFREG is never read back, so they change nothing it
/// computes). Every step of the groups that settle on both must show the console's value
/// (bits 23-8 of its input sum); `--nocapture` prints each seed's steps in step order.
#[test]
fn dsp_steps_match_the_console() {
    let mut total_bad = 0;
    let console = hw("dsp_slice.txt");
    let mut by_seed: HashMap<u32, HashMap<usize, String>> = HashMap::new();
    for l in lines(&console, "O ") {
        let f: Vec<&str> = l.split(' ').collect();
        if f.len() < 4 {
            continue;
        }
        let g: usize = f[2].parse().unwrap();
        by_seed.entry(f[1].parse().unwrap()).or_default().insert(g, if f[3] == "S" { f[4].to_string() } else { String::new() });
    }
    let mut seeds: Vec<u32> = by_seed.keys().copied().collect();
    seeds.sort();
    for seed in seeds {
        let c = dsp_case(seed);
        let mut used = 0u32;
        let mut obs = Vec::new();
        for s in 0..128 {
            if c.mpro[s][2] & 0x1000 != 0 {
                used |= 1 << (c.mpro[s][2] >> 8 & 15);
            } else {
                obs.push(s);
            }
        }
        let free: Vec<usize> = (0..16).filter(|i| used >> i & 1 == 0).collect();
        // step -> (here, console)
        let mut seen: Vec<(usize, String, String)> = Vec::new();
        for (g, chunk) in obs.chunks(free.len()).enumerate() {
            let Some(there) = by_seed[&seed].get(&g) else { continue };
            let mut v = dsp_case(seed);
            for (i, &st) in chunk.iter().enumerate() {
                v.mpro[st][2] = (v.mpro[st][2] & !0x1F00) | 0x1000 | (free[i] as u16) << 8;
            }
            let (here, settled) = dsp_run(&v, seed, false);
            if there.is_empty() || !settled {
                continue;
            }
            for (i, &st) in chunk.iter().enumerate() {
                let k = free[i];
                seen.push((st, here[4 * k..4 * k + 4].to_string(), there[4 * k..4 * k + 4].to_string()));
            }
            // The program's own EFREGs, from the first group compared.
            if !seen.iter().any(|x| c.mpro[x.0][2] & 0x1000 != 0) {
                for st in 0..128 {
                    if c.mpro[st][2] & 0x1000 != 0 {
                        let k = (c.mpro[st][2] >> 8 & 15) as usize;
                        seen.push((st, here[4 * k..4 * k + 4].to_string(), there[4 * k..4 * k + 4].to_string()));
                    }
                }
            }
        }
        seen.sort();
        let diff: Vec<String> = seen.iter().filter(|(_, h, t)| h != t).map(|(s, h, t)| format!("{s}:{h}/{t}")).collect();
        println!("seed {seed}: {} steps seen, {} differ (step:here/console): {}", seen.len(), diff.len(), diff.join(" "));
        total_bad += diff.len();
    }
    assert_eq!(total_bad, 0, "steps differ (--nocapture shows them)");
}

/// `hil/tests/dsp_reduce`: `dsp_fuzz` cases cut down at random (`variants_roundN.txt`; a
/// cut step only clears ACC), three rounds of the search that found the DSP's undocumented
/// behaviour. Each variant that settles on both must give the console's values
/// (`hil/hw/dsp_reduceN.txt`).
#[test]
fn dsp_cut_programs_match_the_console() {
    let mut bad = Vec::new();
    let mut compared = 0;
    for round in 1..=3 {
        let list = std::fs::read_to_string(root().join(format!("hil/tests/dsp_reduce/variants_round{round}.txt"))).unwrap();
        let console = hw(&format!("dsp_reduce{round}.txt"));
        let results: HashMap<usize, String> = lines(&console, "V ")
            .iter()
            .map(|l| {
                let (k, rest) = l[2..].split_once(' ').unwrap();
                (k.parse().unwrap(), rest.trim().to_string())
            })
            .collect();
        let variants: Vec<(u32, u128)> = list
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                (f[0].parse().unwrap(), u128::from_str_radix(f[1], 16).unwrap())
            })
            .collect();
        assert_eq!(results.len(), variants.len(), "round {round}");
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let found: Vec<(bool, Option<String>)> = std::thread::scope(|sc| {
            let handles: Vec<_> = variants
                .iter()
                .enumerate()
                .collect::<Vec<_>>()
                .chunks(variants.len().div_ceil(threads))
                .map(|chunk| {
                    let chunk = chunk.to_vec();
                    let results = &results;
                    sc.spawn(move || {
                        chunk
                            .into_iter()
                            .map(|(k, &(seed, cut))| {
                                let there = &results[&k];
                                if there == "N" {
                                    return (false, None);
                                }
                                let mut c = dsp_case(seed);
                                for s in 0..128 {
                                    if cut >> s & 1 == 1 {
                                        c.mpro[s] = [0, 0x2000, 0x0002, c.mpro[s][3] & 0x8000];
                                        c.coef[s] = 0;
                                    }
                                }
                                let (a, sa) = dsp_run(&c, seed, false);
                                let (b, sb) = dsp_run(&c, seed, true);
                                if !(sa && sb && a == b) {
                                    return (false, None);
                                }
                                let here = format!("S {a}");
                                (true, (here != *there).then(|| format!("round {round} variant {k} seed {seed}:\n  here    {here}\n  console {there}")))
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        compared += found.iter().filter(|r| r.0).count();
        bad.extend(found.into_iter().filter_map(|r| r.1));
    }
    eprintln!("{compared} cut-down programs compared");
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    assert!(compared >= 300, "{compared} compared");
}
