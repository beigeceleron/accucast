//! The console programs themselves, run on the whole machine: the KOS ELFs in
//! `hil/tests/*` booted as dcload-ip would start them (`accucast_core::machine`), their
//! console output compared with what the console printed (`hil/hw/*.txt`).
//!
//! Unlike `hw_suites.rs`, which replays each suite's scenarios on a hand-built
//! model, this runs KOS's startup, its threads, timers, the SPG and the Maple
//! bus, and the compiled scenario code.
//!
//! The ELFs are build products (`make -C hil/tests/<suite>` with the KOS
//! toolchain) and are not committed; a missing one skips its test with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_core::maple::controller::{Controller, PadState, button};
use accucast_core::maple::vmu::{Card, CardRef, Vmu};
use accucast_core::memmap::Dreamcast;
use accucast_core::rtc::Rtc;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn lines(s: &str, prefix: &str) -> Vec<String> {
    s.lines().filter(|l| l.starts_with(prefix)).map(String::from).collect()
}

/// Console output of `hil/tests/<suite>/<suite>.elf`, or `None` if it is not built.
fn run(suite: &str) -> Option<String> {
    run_with(suite, PadState::default()).map(|(out, _)| out)
}

/// The same, with the console's Maple setup: a controller in port A, held as
/// `pad` throughout, and a VMU with a freshly formatted card in its first slot.
/// Also returns the card.
fn run_with(suite: &str, pad: PadState) -> Option<(String, CardRef)> {
    let path = root().join("hil/tests").join(suite).join(format!("{suite}.elf"));
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/{suite})", path.display());
        return None;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    let (controller, handle) = Controller::new();
    handle.set(pad);
    m.mem().maple.ports[0] = Some(Box::new(controller));
    let (vmu, card) = Vmu::new(Card::formatted([0x20, 0x26, 0x11, 0x27, 0, 0, 0, 4]));
    m.mem().maple.slots[0][0] = Some(Box::new(vmu));
    // A fixed clock, so runs are repeatable: 2026-11-27 00:00:00 UTC.
    m.mem().rtc = Rtc::new((1_795_737_600 + accucast_core::rtc::UNIX_DELTA) as u32);
    m.boot_dcload(&elf);
    let stop = m.run(200_000_000);
    assert_eq!(stop, Stop::Exit, "{suite} did not exit; pc {:08x}", m.cpu.pc);
    Some((String::from_utf8_lossy(&m.dcload.console).into_owned(), card))
}

fn hw(name: &str) -> String {
    std::fs::read_to_string(root().join("hil/hw").join(name)).unwrap()
}

/// The DMA controller and CH2-DMA (hil/tests/dma_suite). The `DMA boot` lines are
/// left out: the CH2 registers keep whatever the previous program left, so they change
/// from run to run on the console (`Dmac::at_boot` has the values after a reset).
#[test]
fn dma_suite_elf_matches_the_console() {
    let Some(out) = run("dma_suite") else { return };
    let keep = |v: Vec<String>| v.into_iter().filter(|l| !l.starts_with("DMA boot")).collect::<Vec<_>>();
    let emu = keep(lines(&out, "DMA "));
    let console = keep(lines(&hw("dma_suite.txt"), "DMA "));
    assert!(console.len() > 40);
    for (e, c) in emu.iter().zip(&console) {
        assert_eq!(e, c);
    }
    assert_eq!(emu.len(), console.len(), "{out}");
}

#[test]
fn sq_suite_elf_matches_the_console() {
    let Some(out) = run("sq_suite") else { return };
    assert_eq!(lines(&out, "SQ "), lines(&hw("sq_suite.txt"), "SQ "));
}

/// Scenario 19 is left out as in `hw_suites.rs` (unexplained on the console).
#[test]
fn cache_suite_elf_matches_the_console() {
    let Some(out) = run("cache_suite") else { return };
    // The line KOS printed for the console's controller (hil/suite-run.log).
    assert!(out.contains("  A0: Dreamcast Controller           (01000000: Controller)\n  A1: Visual Memory                  (0e000000: Clock, LCD, MemoryCard)\n"), "{out}");
    let emu = lines(&out, "CS ");
    let console = lines(&hw("cache_suite.txt"), "CS ");
    assert_eq!(emu.len(), console.len(), "{out}");
    for (e, c) in emu.iter().zip(&console) {
        if !e.starts_with("CS 19 ") {
            assert_eq!(e, c);
        }
    }
}

/// KOS's controller driver against the pad model: `hil/tests/pad_read` prints
/// what `maple_dev_status` reports while the pad is held.
#[test]
fn pad_read_sees_the_held_controller() {
    let pad = PadState { buttons: button::A | button::START, rtrig: 0x40, ltrig: 0xFF, joy: (0, 0xFF), joy2: (0x80, 0x80) };
    let Some((out, _)) = run_with("pad_read", pad) else { return };
    let got = lines(&out, "PAD ");
    assert_eq!(got[0], "PAD port=0 unit=0 caps=fe060f00 name=Dreamcast Controller");
    assert_eq!(got.len(), 4, "{out}");
    for (i, l) in got[1..].iter().enumerate() {
        assert_eq!(*l, format!("PAD {i} buttons=0000000c ltrig=255 rtrig=64 joy=-128,127 joy2=0,0"));
    }
}

/// KOS's VMU file system on the VMU model: `hil/tests/vmu_rw` writes a 600-byte
/// file to /vmu/a1, reads it back, lists the card and deletes the file.
#[test]
fn vmu_rw_writes_reads_and_deletes_a_file() {
    let Some((out, card)) = run_with("vmu_rw", PadState::default()) else { return };
    let got = lines(&out, "VMU ");
    let want = [
        "VMU unit=A1 name=Visual Memory funcs=0e000000 fd0=403f7e7e",
        "VMU free=200",
        "VMU wrote=600",
        "VMU free=198",
        "VMU read=600 match=1",
        "VMU dir . -1",
        "VMU dir .. -1",
        "VMU dir EMUTEST 1024",
        "VMU unlink=0",
        "VMU free=200",
    ];
    assert_eq!(got, want, "{out}");
    let c = card.borrow();
    assert!(c.dirty);
    // The two data blocks KOS used still hold the file (unlink only frees them):
    // it allocates from the top of the user area down.
    let pattern: Vec<u8> = (0..512).map(|i| b'a' + (i % 26) as u8).collect();
    assert_eq!(&c.flash[199 * 512..200 * 512], &pattern[..]);
}

/// The AICA clock through KOS: `hil/tests/clock_read` reads it, sets it, and
/// sees it advance with machine time.
#[test]
fn clock_read_sees_the_rtc() {
    let Some((out, _)) = run_with("clock_read", PadState::default()) else { return };
    let got = lines(&out, "RTC ");
    assert_eq!(got.len(), 3, "{out}");
    // KOS read the clock at boot, a fraction of a second before main.
    assert_eq!(got[0], "RTC start=1795737600 boot=1795737600");
    assert_eq!(got[1], "RTC set rv=0 now=1000000000");
    assert_eq!(got[2], "RTC later=1000000002 delta=2");
}

/// Scenarios where accucast-core and the console still disagree, with the reason. Every
/// other scenario's lines must match `hil/hw/exc_suite/exc_out.txt` exactly.
/// None now: `sc_i_latency` (TMU1 has already underflowed when the LDC unmasks) was the
/// last, and the timing model gets it.
const EXC_KNOWN: &[(&str, &str)] = &[];

/// `hil/tests/exc_suite` run on the emulator, every scenario but the opcode sweep,
/// against the console's output (2026-11-29). The program reads `exc.bin` and
/// `exc.list` from the directory baked in at build time, through dcload's `/pc`;
/// the test gives dcload a private root holding them there.
#[test]
fn exc_suite_elf_matches_the_console() {
    let path = root().join("hil/tests/exc_suite/exc_suite.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/exc_suite)", path.display());
        return;
    };
    let exc = root().join("hil/exc");
    let out_dir = root().join("hil/out/exc_suite").canonicalize().unwrap_or_else(|_| {
        std::fs::create_dir_all(root().join("hil/out/exc_suite")).unwrap();
        root().join("hil/out/exc_suite").canonicalize().unwrap()
    });
    let tmp = std::env::temp_dir().join(format!("exc_suite_test_{}", std::process::id()));
    let dir = tmp.join(out_dir.strip_prefix("/").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(exc.join("exc.bin"), dir.join("exc.bin")).unwrap();
    let list: String = std::fs::read_to_string(exc.join("exc.list"))
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with("sw_"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(dir.join("exc.list"), list).unwrap();

    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    m.dcload.root = Some(tmp.clone());
    m.boot_dcload(&elf);
    let stop = m.run(400_000_000);
    assert_eq!(stop, Stop::Exit, "exc_suite did not exit; pc {:08x}", m.cpu.pc);
    let emu = std::fs::read_to_string(dir.join("exc_out.txt")).unwrap();
    std::fs::remove_dir_all(&tmp).ok();

    let scenario = |l: &str| l.split_whitespace().nth(1).unwrap_or("").to_string();
    let keep = |l: &&str| l.starts_with("EX ") && !EXC_KNOWN.iter().any(|(n, _)| scenario(l) == *n);
    let console = hw("exc_suite/exc_out.txt");
    let hw_lines: Vec<&str> = console.lines().filter(keep).filter(|l| !l.starts_with("EX sw_")).collect();
    let emu_lines: Vec<&str> = emu.lines().filter(keep).collect();
    assert!(hw_lines.len() > 300, "{} console lines", hw_lines.len());
    for (h, e) in hw_lines.iter().zip(&emu_lines) {
        assert_eq!(h, e, "first difference");
    }
    assert_eq!(hw_lines.len(), emu_lines.len());
}

/// The cycles of each timed kernel in a probe's output: lines whose first word is
/// `prefix` or, for `miss_tails`, any of its `MT` words (`MTw`, `MTiw`, ...), keyed by the
/// text before `base=` (a measured cost too) or `c=` and how many times that text came
/// before; the value is the kernel's warm repeats (all after the first, cold, one).
fn kernel_cycles(s: &str, prefix: &str) -> std::collections::HashMap<(String, usize), Vec<u64>> {
    let mut d = std::collections::HashMap::new();
    for l in s.lines() {
        let word = l.split(' ').next().unwrap_or("");
        if !(word == prefix || prefix == "MT" && word.starts_with("MT")) {
            continue;
        }
        let Some(at) = l.find("c=") else { continue };
        let key = l[..l.find(" base=").unwrap_or(at)].trim_end().to_string();
        let v: Vec<u64> = l[at + 2..].split(',').map_while(|x| x.trim().parse().ok()).collect();
        let warm = if v.len() > 1 { v[1..].to_vec() } else { v };
        let mut n = 0;
        while d.contains_key(&(key.clone(), n)) {
            n += 1;
        }
        d.insert((key, n), warm);
    }
    d
}

/// `hil/tests/miss_tails` (a store or load miss, K NOPs, then what might wait for its fill)
/// and `hil/tests/mmu_timing` (loops of misses, write-backs and cache instructions): who
/// waits for an operand-cache fill and how long a store miss holds the pipeline (`bsc.rs`,
/// the store gate). The console does not repeat to the cycle (where the RAM refresh falls
/// is set before the program starts), so each kernel is scored against the range of the
/// warm repeats of four console runs of the same ELF (`hil/hw/<probe>.txt`, `_2` to `_4`;
/// console runs agree with each other on 1,103-1,121 of `miss_tails`' 1,136 kernels and
/// 156-172 of `mmu_timing`'s 175 loops within a cycle). Held to what the model reached on
/// 2026-12-08: `miss_tails` 1,087 kernels inside the range (within a cycle of it) and none
/// more than 2 out; `mmu_timing` 146 loops inside it and none over 3% out (the rest is
/// small and systematic: `st_walk` +8, `pref_cold` -6, dirty-victim loops -5 to -21).
#[test]
fn store_misses_and_fills_are_timed_as_on_the_console() {
    for (probe, prefix) in [("miss_tails", "MT"), ("mmu_timing", "M")] {
        let path = root().join("hil/tests").join(probe).join(format!("{probe}.elf"));
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("skipping: {} not built (make -C hil/tests/{probe})", path.display());
            continue;
        };
        let elf = Elf::parse(&bytes).unwrap();
        let mut m = Machine::new(Dreamcast::new());
        let (controller, _) = Controller::new();
        m.mem().maple.ports[0] = Some(Box::new(controller));
        m.mem().rtc = Rtc::new((1_795_737_600 + accucast_core::rtc::UNIX_DELTA) as u32);
        m.boot_dcload(&elf);
        m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
        let stop = m.run(2_000_000_000);
        assert_eq!(stop, Stop::Exit, "{probe} did not exit; pc {:08x}", m.cpu.pc);
        let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
        let here = kernel_cycles(&out, prefix);
        let runs: Vec<_> = ["".to_string(), "_2".into(), "_3".into(), "_4".into()]
            .iter()
            .map(|n| kernel_cycles(&hw(&format!("{probe}{n}.txt")), prefix))
            .collect();
        assert!(runs.iter().all(|r| r.len() == here.len()), "{probe}: kernels here and in each console run");
        let (mut inside, mut out_of) = (0, Vec::new());
        for (k, h) in &here {
            let e = *h.iter().min().unwrap();
            let all = runs.iter().flat_map(|r| r[k].iter().copied());
            let (lo, hi) = all.fold((u64::MAX, 0), |(lo, hi), x| (lo.min(x), hi.max(x)));
            let d = if e + 1 < lo { lo - e } else if e > hi + 1 { e - hi } else { 0 };
            if d == 0 {
                inside += 1;
            } else if probe == "miss_tails" && d > 2 || probe == "mmu_timing" && d * 100 > 3 * lo {
                out_of.push(format!("{} here {e}, console {lo}-{hi}", k.0));
            }
        }
        eprintln!("{probe}: {inside} of {} inside the console's range", here.len());
        assert!(out_of.is_empty(), "{probe} too far from the console:\n{}", out_of.join("\n"));
        let floor = if probe == "miss_tails" { 1080 } else { 145 };
        assert!(inside >= floor, "{probe}: {inside} of {} inside the console's range", here.len());
    }
}

/// `hil/tests/itlb_timing`: the MMU's own costs. An ITLB miss the UTLB answers holds the
/// fetch 7 cycles (rings of five to eight pages; true LRU replacement, so a ring of seven
/// or eight misses two or four jumps more), or starts an instruction-cache fill 7 cycles
/// later; an instruction TLB miss searches the UTLB for as long before it is raised;
/// LDTLB takes three cycles with nothing beside it; a PTEH write one more than the other
/// MMU registers; and accesses to the TLB and cache arrays are fast or slow, a slow one
/// with a 28-cycle window (`Bsc::array`). Each line is scored against the range of four console
/// runs, as in [`store_misses_and_fills_are_timed_as_on_the_console`]; 111 of the 193 lines
/// held were inside it on 2026-12-16, the rest within 1%. Not held:
/// - lines with an instruction-cache miss (`icache`, `both`), which are 4 to 6 cycles
///   out in every view, P1's included (the fill, not the MMU): `both` is held as its
///   difference from `icache`;
/// - array accesses in loops shorter than five instructions (`ld`/`st` of an array 1,024
///   times, `a1`, `*_then_ram`, `seq`) and a load's use 16 or 24 instructions on: not
///   held here since before the arrays' model covered them
///   ([`array_accesses_are_fast_or_slow_as_on_the_console`] takes every line);
/// - the instruction TLB miss through a handler of our own (`xv imiss`, `xv irefill`),
///   allowed 3 cycles.
#[test]
fn mmu_costs_are_timed_as_on_the_console() {
    let path = root().join("hil/tests/itlb_timing/itlb_timing.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/itlb_timing)", path.display());
        return;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    let (controller, _) = Controller::new();
    m.mem().maple.ports[0] = Some(Box::new(controller));
    m.boot_dcload(&elf);
    m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
    let stop = m.run(2_000_000_000);
    assert_eq!(stop, Stop::Exit, "itlb_timing did not exit; pc {:08x}", m.cpu.pc);
    let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
    let console: Vec<String> = ["", "_2", "_3", "_4"].iter().map(|n| hw(&format!("itlb_timing{n}.txt"))).collect();
    // What the console read back (the ITLB after a ring, MMUCR) is the same in every run.
    let state = |s: &str| s.lines().filter(|l| l.starts_with("S ")).map(str::to_string).collect::<Vec<_>>();
    assert_eq!(state(&out), state(&console[0]), "itlb_timing state lines");
    let here = kernel_cycles(&out, "I");
    let runs: Vec<_> = console.iter().map(|s| kernel_cycles(s, "I")).collect();
    assert!(runs.iter().all(|r| r.len() == here.len()), "itlb_timing: kernels here and in each console run");
    let range = |k: &(String, usize)| {
        let all = runs.iter().flat_map(|r| r[k].iter().copied());
        all.fold((u64::MAX, 0), |(lo, hi), x| (lo.min(x), hi.max(x)))
    };
    let short_array = |name: &str| {
        let w: Vec<&str> = name.split(' ').collect();
        let array = |s: &str| s != "ram" && s != "mmucr" && s != "pteh" && s != "ptel" && s != "ptea" && s != "ttb";
        match w.as_slice() {
            ["I", "seq", ..] => true,
            ["I", "ld" | "st" | "ld_then_ram" | "st_then_ram", a] => array(a),
            ["I", "ld" | "ld_use" | "st", a, k] => array(a) && (*k == "a1" || *k == "a16" && w[1] == "ld_use" || *k == "a24"),
            _ => false,
        }
    };
    let (mut inside, mut held, mut out_of) = (0, 0, Vec::new());
    for (k, h) in &here {
        let name = k.0.as_str();
        if name.contains(" icache") || name.contains(" both") || short_array(name) {
            continue;
        }
        held += 1;
        let e = *h.iter().min().unwrap();
        let (lo, hi) = range(k);
        let d = if e + 1 < lo { lo - e } else if e > hi + 1 { e - hi } else { 0 };
        let allowed = if name.starts_with("I xv imiss") || name.starts_with("I xv irefill") { 3 } else { 2.max(lo / 100) };
        if d == 0 {
            inside += 1;
        } else if d > allowed {
            out_of.push(format!("{name} here {e}, console {lo}-{hi}"));
        }
    }
    // Four ITLB misses behind instruction-cache misses: what they add to the fills alone
    // (26 cycles in 4 KB pages on the console, 30 in 1 MB pages; a cycle a miss allowed).
    for view in ["v4k", "v1m"] {
        let key = |s: &str| (format!("I lap4 {view} {s}"), 0);
        let add_here = *here[&key("both")].iter().min().unwrap() as i64 - *here[&key("icache")].iter().min().unwrap() as i64;
        let add_console = range(&key("both")).0 as i64 - range(&key("icache")).0 as i64;
        if (add_here - add_console).abs() > 4 {
            out_of.push(format!("lap4 {view}: an ITLB miss on a fill adds {add_here} here, {add_console} on the console"));
        }
    }
    eprintln!("itlb_timing: {inside} of the {held} lines held inside the console's range");
    assert!(out_of.is_empty(), "itlb_timing too far from the console:\n{}", out_of.join("\n"));
    assert!(inside >= 108, "itlb_timing: {inside} of the {held} lines held inside the console's range");
}

/// `hil/tests/mmu_detail`: TLB protection exceptions and the arrays in more detail. A data
/// access the UTLB refuses (a write to a read-only page, a first write to a clean page)
/// raises its exception 4 cycles later than an address error (`X` lines, through a
/// handler of our own). Of the array lines (`A`), held where the model is meant to fit:
/// an access with 14 or more instructions after it before the next access to the arrays
/// or to an on-chip register (`pad`, `use`, `then`; `pair` from 22 apart), and loops of
/// five cycles or more. Not held, as the console does them in ways not modelled (see
/// `Bsc::array`): accesses closer together than that in straight code (two 3 to 10
/// instructions apart cost about one; a register read soon after waits for the access to
/// be over, or goes first and does not); four-cycle loops (two accesses in 28 cycles); a
/// load whose value is used two instructions on (9 cycles a turn). 321 of the 341 lines
/// held were inside the range of four console runs on 2026-12-18, the rest within 1%
/// (3 cycles for two accesses 22 or 26 instructions apart). Since then the model covers
/// the lines not held here too: [`array_accesses_are_fast_or_slow_as_on_the_console`]
/// takes every line, a repeat at a time.
#[test]
fn tlb_exceptions_and_arrays_are_timed_as_on_the_console() {
    let path = root().join("hil/tests/mmu_detail/mmu_detail.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/mmu_detail)", path.display());
        return;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    let (controller, _) = Controller::new();
    m.mem().maple.ports[0] = Some(Box::new(controller));
    m.boot_dcload(&elf);
    m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
    let stop = m.run(2_000_000_000);
    assert_eq!(stop, Stop::Exit, "mmu_detail did not exit; pc {:08x}", m.cpu.pc);
    let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
    let console: Vec<String> = ["", "_2", "_3", "_4"].iter().map(|n| hw(&format!("mmu_detail{n}.txt"))).collect();
    let state = |s: &str| s.lines().filter(|l| l.starts_with("S ")).map(str::to_string).collect::<Vec<_>>();
    assert_eq!(state(&out), state(&console[0]), "mmu_detail state lines (exception codes, counts)");
    let (mut inside, mut held, mut out_of) = (0, 0, Vec::new());
    for prefix in ["A", "X"] {
        let here = kernel_cycles(&out, prefix);
        let runs: Vec<_> = console.iter().map(|s| kernel_cycles(s, prefix)).collect();
        assert!(runs.iter().all(|r| r.len() == here.len()), "mmu_detail {prefix}: kernels here and in each console run");
        for (k, h) in &here {
            let w: Vec<&str> = k.0.split(' ').collect();
            let keep = match w.as_slice() {
                ["X", ..] => true,
                [_, "pad" | "pair" | "use" | "then", ..] => {
                    let arr = w[w.len() - 2];
                    let n: u32 = w[w.len() - 1].trim_start_matches("k=").parse().unwrap();
                    arr == "ram" || n >= if w[1] == "pair" { 22 } else { 14 }
                }
                [_, "loop", body, arr] => {
                    let b = body.as_bytes();
                    let (acc_ld, x1, x2) = (body.starts_with("ld"), b[2], b[3]);
                    *arr == "ram" || !(x2 == b'n' || x2 == b'm' || acc_ld && x1 != b'u' && x2 == b'u')
                }
                _ => panic!("unknown line {}", k.0),
            };
            if !keep {
                continue;
            }
            held += 1;
            let e = *h.iter().min().unwrap();
            let all = runs.iter().flat_map(|r| r[k].iter().copied());
            let (lo, hi) = all.fold((u64::MAX, 0), |(lo, hi), x| (lo.min(x), hi.max(x)));
            // The refused accesses and the address error repeat to the cycle on the
            // console: held exactly.
            let exact = matches!(w.as_slice(), ["X", "pv_write" | "init_write" | "addr_err", ..]);
            // (Two accesses 22 or 26 instructions apart cost 3 cycles less on the console
            // than two apart from each other: not modelled.)
            let far_pair = matches!(w.as_slice(), ["A", "pair", _, _, "k=22" | "k=26"]);
            let d = if e + 1 < lo { lo - e } else if e > hi + 1 { e - hi } else { 0 };
            if exact && (e < lo || e > hi) {
                out_of.push(format!("{} here {e}, console {lo}-{hi} (held exactly)", k.0));
            } else if d == 0 {
                inside += 1;
            } else if d > if far_pair { 3 } else { 2.max(lo / 100) } {
                out_of.push(format!("{} here {e}, console {lo}-{hi}", k.0));
            }
        }
    }
    eprintln!("mmu_detail: {inside} of the {held} lines held inside the console's range");
    assert!(out_of.is_empty(), "mmu_detail too far from the console:\n{}", out_of.join("\n"));
    assert!(inside >= 318, "mmu_detail: {inside} of the {held} lines held inside the console's range");
}

/// `hil/tests/mmu_user`: TLB protection with user-mode code (run from an RTE until its
/// first exception, which a handler of its own takes back). The exception codes and
/// addresses are the console's; a refused fetch (user mode, a privileged page) and the
/// address error of a user jump into P1 take the console's cycles exactly, and an ITLB
/// refill before a refused fetch or a TRAPA its 7. The other lines start with a TRAPA or
/// an access straight after an RTE made with SR.BL already clear, which is not followed
/// by the wait a handler's RTE is (BL set): the emulator is still a cycle more than the
/// console there (two for a refused data access), in user and privileged mode, with
/// translation on or off (docs/sh4-timing.md, "The MMU"). Held within 2.
#[test]
fn user_mode_tlb_protection_is_timed_as_on_the_console() {
    let path = root().join("hil/tests/mmu_user/mmu_user.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/mmu_user)", path.display());
        return;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    let (controller, _) = Controller::new();
    m.mem().maple.ports[0] = Some(Box::new(controller));
    m.boot_dcload(&elf);
    m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
    let stop = m.run(2_000_000_000);
    assert_eq!(stop, Stop::Exit, "mmu_user did not exit; pc {:08x}", m.cpu.pc);
    let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
    // name -> (warm cycles, code, tea)
    let parse = |s: &str| {
        let mut d = std::collections::BTreeMap::new();
        for l in s.lines().filter(|l| l.starts_with("U ")) {
            let (name, rest) = l[2..].split_once(" c=").unwrap();
            let mut f = rest.split(' ');
            let c: Vec<u64> = f.next().unwrap().split(',').map(|x| x.parse().unwrap()).collect();
            let code = f.next().unwrap().trim_start_matches("code=").to_string();
            let tea = f.next().unwrap().trim_start_matches("tea=").to_string();
            d.insert(name.to_string(), (c[1].min(c[2]), code, tea));
        }
        d
    };
    let here = parse(&out);
    let state = |s: &str| s.lines().filter(|l| l.starts_with("S ")).map(str::to_string).collect::<Vec<_>>();
    let mut bad = Vec::new();
    for n in ["", "_2", "_3", "_4"] {
        let text = hw(&format!("mmu_user{n}.txt"));
        assert_eq!(state(&out), state(&text), "mmu_user state lines against console run {n}");
        let console = parse(&text);
        assert_eq!(here.len(), console.len(), "mmu_user lines");
        for (name, (c, code, tea)) in &console {
            let (h, hcode, htea) = &here[name];
            // TRAPA leaves TEA as the program before left it.
            if hcode != code || (code != "160" && htea != tea) {
                bad.push(format!("{name}: code {hcode} tea {htea} here, {code} {tea} on the console"));
            }
            let exact = name.starts_with("fetch_");
            let d = h.abs_diff(*c);
            if exact && d != 0 || d > 2 {
                bad.push(format!("{name}: {h} here, {c} on the console run {n}"));
            }
        }
        for (with, without) in [("trapa_itlb", "trapa"), ("trapa priv_at_itlb", "trapa priv_at")] {
            let refill = |d: &std::collections::BTreeMap<String, (u64, String, String)>| d[with].0 as i64 - d[without].0 as i64;
            if refill(&here) != refill(&console) {
                bad.push(format!("{with}: the refill adds {} here, {} on the console", refill(&here), refill(&console)));
            }
        }
    }
    assert!(bad.is_empty(), "mmu_user against the console:\n{}", bad.join("\n"));
}

/// `hil/tests/fill_after_stall`: a branch to a line not in the instruction cache, against
/// what comes right before the branch. When the branch issues beside an instruction that
/// waited for an operand (a load's use, `STS MACL`'s use, `TST` of a loaded value before
/// a delayed branch), the target reaches the issue `TARGET_LATE` cycles after its word is
/// in (`sh4::timing`); otherwise as before. Each line within a cycle of the range of four
/// console runs; on the interpreter and on the fast core. And `hil/tests/fetch_early`'s
/// `C` lines (a stub right before the target's line; a load, a P4 read or MUL.L's
/// `STS MACL` used before the BT, or not), in the range of its four runs: with
/// the target in a word's second half the kernel's RTS returns a cycle later, to a line
/// in the cache just as the body's fill is over, and waits for the fill (`target_due`).
#[test]
fn a_cold_target_after_a_wait_is_filled_as_on_the_console() {
    let path = root().join("hil/tests/fill_after_stall/fill_after_stall.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/fill_after_stall)", path.display());
        return;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let runs: Vec<_> = ["", "_2", "_3", "_4"].iter().map(|n| kernel_cycles(&hw(&format!("fill_after_stall{n}.txt")), "C")).collect();
    let warm: Vec<_> = ["", "_2", "_3", "_4"].iter().map(|n| kernel_cycles(&hw(&format!("fill_after_stall{n}.txt")), "W")).collect();
    let early: Vec<_> = ["", "_2", "_3", "_4"].iter().map(|n| kernel_cycles(&hw(&format!("fetch_early{n}.txt")), "C")).collect();
    let early_elf = std::fs::read(root().join("hil/tests/fetch_early/fetch_early.elf")).ok().map(|b| Elf::parse(&b).unwrap());
    if early_elf.is_none() {
        eprintln!("skipping fetch_early: not built (make -C hil/tests/fetch_early)");
    }
    // A cycle or two quick: MUL.L; STS MACL with MACL not used before the BT. A cycle slow:
    // nothing before the BT, the target at 0 modulo 4. The body's line is emptied by two
    // writes to the instruction cache's address array just before, the first of them slow
    // (`Bsc::array`): the JSR to the timed call waits for its window, whose end (an even
    // cycle) sets the phase the fill's start on the bus meets. Each with the emulator's
    // own count.
    const EARLY_KNOWN: &[(&str, u64)] = &[("C none off=0", 33), ("C mul_nouse off=0", 37), ("C mul_nouse off=2", 37)];
    for fast in [false, true] {
        let mut m = Machine::new(Dreamcast::new());
        let (controller, _) = Controller::new();
        m.mem().maple.ports[0] = Some(Box::new(controller));
        m.boot_dcload(&elf);
        if fast {
            m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
        }
        let stop = m.run(2_000_000_000);
        assert_eq!(stop, Stop::Exit, "fill_after_stall did not exit; pc {:08x}", m.cpu.pc);
        let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
        let mut bad = Vec::new();
        for (prefix, console) in [("C", &runs), ("W", &warm)] {
            let here = kernel_cycles(&out, prefix);
            assert!(console.iter().all(|r| r.len() == here.len() && !here.is_empty()), "fill_after_stall {prefix} lines");
            for (k, h) in &here {
                let e = *h.iter().min().unwrap();
                let all = console.iter().flat_map(|r| r[k].iter().copied());
                let (lo, hi) = all.fold((u64::MAX, 0), |(lo, hi), x| (lo.min(x), hi.max(x)));
                if e + 1 < lo || e > hi + 1 {
                    bad.push(format!("{}: {e} here, console {lo}-{hi}", k.0));
                }
            }
        }
        assert!(bad.is_empty(), "fill_after_stall ({}):\n{}", if fast { "fast core" } else { "interpreter" }, bad.join("\n"));
        let Some(elf) = &early_elf else { continue };
        let mut m = Machine::new(Dreamcast::new());
        let (controller, _) = Controller::new();
        m.mem().maple.ports[0] = Some(Box::new(controller));
        m.boot_dcload(elf);
        if fast {
            m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
        }
        assert_eq!(m.run(2_000_000_000), Stop::Exit, "fetch_early did not exit; pc {:08x}", m.cpu.pc);
        let here = kernel_cycles(&String::from_utf8_lossy(&m.dcload.console), "C");
        assert!(early.iter().all(|r| r.len() == here.len()) && here.len() == 10, "fetch_early C lines");
        let mut bad = Vec::new();
        for (k, h) in &here {
            let e = *h.iter().min().unwrap();
            let (lo, hi) = early.iter().flat_map(|r| r[k].iter().copied()).fold((u64::MAX, 0), |(lo, hi), x| (lo.min(x), hi.max(x)));
            // (Exactly in the console's range: its four runs agree but for one repeat.)
            let out = e < lo || e > hi;
            let known = EARLY_KNOWN.iter().find(|x| x.0 == k.0);
            if out != known.is_some() || known.is_some_and(|x| x.1 != e) || e + 2 < lo || e > hi + 1 {
                bad.push(format!("{}: {e} here, console {lo}-{hi}{}", k.0, if out { "" } else { " (listed as known: now right)" }));
            }
        }
        assert!(bad.is_empty(), "fetch_early ({}):\n{}", if fast { "fast core" } else { "interpreter" }, bad.join("\n"));
    }
}

/// `hil/tests/fill_target`: a branch to each place in a line, cold (`C`: the target's line
/// and the next out of the cache), warm (`W`) and with only the next line out (`N`), the
/// branch beside a wait or not, the target an ADD or a load. What it holds: from a branch
/// in a line's third-to-last word the fetch runs on into the next line, and fills it,
/// when it has got there by the cycle after the branch (`ADD; ADD; RTS` at 16 does, `LD;
/// ADD; RTS` there, a cycle sooner at the RTS, does not), cold or warm alike; and a late
/// target (`TARGET_LATE`) has its line filled on time, the next line's fill after it
/// too, while the target and the fetch from it come late (after a wait the next line
/// is no later than with none when the target is near the line's end). Every line
/// within 4 cycles of the range of four console runs (a missed or extra fill is ~20),
/// and 372 of the 384 within a cycle (376 on 2026-12-17; the rest: a load used at a
/// cold target, 2 quick).
#[test]
fn the_fetch_runs_on_into_the_next_line_as_on_the_console() {
    let path = root().join("hil/tests/fill_target/fill_target.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/fill_target)", path.display());
        return;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let console: Vec<String> = ["", "_2", "_3", "_4"].iter().map(|n| hw(&format!("fill_target{n}.txt"))).collect();
    for fast in [false, true] {
        let mut m = Machine::new(Dreamcast::new());
        let (controller, _) = Controller::new();
        m.mem().maple.ports[0] = Some(Box::new(controller));
        m.boot_dcload(&elf);
        if fast {
            m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
        }
        let stop = m.run(2_000_000_000);
        assert_eq!(stop, Stop::Exit, "fill_target did not exit; pc {:08x}", m.cpu.pc);
        let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
        let (mut close, mut n, mut bad) = (0, 0, Vec::new());
        for prefix in ["C", "W", "N"] {
            let here = kernel_cycles(&out, prefix);
            let runs: Vec<_> = console.iter().map(|s| kernel_cycles(s, prefix)).collect();
            assert!(runs.iter().all(|r| r.len() == here.len()) && here.len() == 128, "fill_target {prefix} lines");
            for (k, h) in &here {
                let e = *h.iter().min().unwrap();
                let all = runs.iter().flat_map(|r| r[k].iter().copied());
                let (lo, hi) = all.fold((u64::MAX, 0), |(lo, hi), x| (lo.min(x), hi.max(x)));
                let d = if e < lo { lo - e } else { e.saturating_sub(hi) };
                n += 1;
                close += (d <= 1) as usize;
                if d > 4 {
                    bad.push(format!("{}: {e} here, console {lo}-{hi}", k.0));
                }
            }
        }
        let core = if fast { "fast core" } else { "interpreter" };
        assert!(bad.is_empty(), "fill_target ({core}):\n{}", bad.join("\n"));
        assert!(close >= 372, "fill_target ({core}): {close} of {n} within a cycle");
    }
}

/// A branch within three instructions after an access to one of the CPU's own registers
/// that held the pipeline fetches its target early: a target in a word's second half
/// pairs its first instruction with the next (a branch with nothing held before it issues
/// such a target alone: `fetch_phase`'s `bt`/`bra` entries). Every probe's kernel is
/// called by a JSR right after the performance counter's read; `fetch_early`'s `p4` stub
/// reads MMUCR, uses it, then BT; `fetch_hold` reads MMUCR or writes PTEH with 0 to 8
/// ADDs before BT (and has nothing, a hit, a load's use or the multiplier's wait there,
/// which do not; its misses and P2 loads, which do on the console, are not modelled).
/// `hil/tests/fetch_map`, `fetch_queue`, `fetch_phase`, `fetch_early` and `fetch_hold`,
/// their lines with RAM in place of the array (`ram`: what the array rule does not
/// touch), all in the range of four console runs, on the interpreter and the fast core
/// (which leaves those instructions and the target to the interpreter).
#[test]
fn a_branch_after_a_held_p4_access_fetches_its_target_early_as_on_the_console() {
    for name in ["fetch_map", "fetch_queue", "fetch_phase", "fetch_early", "fetch_hold"] {
        let path = root().join(format!("hil/tests/{name}/{name}.elf"));
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("skipping: {} not built (make -C hil/tests/{name})", path.display());
            continue;
        };
        let elf = Elf::parse(&bytes).unwrap();
        let console: Vec<String> = ["", "_2", "_3", "_4"].iter().map(|n| hw(&format!("{name}{n}.txt"))).collect();
        let prefixes: &[&str] = match name {
            "fetch_map" => &["M"],
            "fetch_queue" => &["F", "S", "B"],
            "fetch_early" => &["E"],
            "fetch_hold" => &["H"],
            _ => &["P"],
        };
        for fast in [false, true] {
            let mut m = Machine::new(Dreamcast::new());
            m.boot_dcload(&elf);
            if fast {
                m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
            }
            let stop = m.run(2_000_000_000);
            assert_eq!(stop, Stop::Exit, "{name} did not exit; pc {:08x}", m.cpu.pc);
            let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
            let (mut n, mut bad) = (0, Vec::new());
            for prefix in prefixes {
                let here = kernel_cycles(&out, prefix);
                let runs: Vec<_> = console.iter().map(|s| kernel_cycles(s, prefix)).collect();
                assert!(runs.iter().all(|r| r.len() == here.len()) && !here.is_empty(), "{name} {prefix} lines");
                let modelled = |k: &str| match name {
                    "fetch_hold" => !["H miss ", "H smiss ", "H p2 "].iter().any(|p| k.starts_with(p)),
                    _ => k.contains(" ram"),
                };
                for (k, h) in here.iter().filter(|(k, _)| modelled(&k.0)) {
                    let e = *h.iter().min().unwrap();
                    let all = runs.iter().flat_map(|r| r[k].iter().copied());
                    let (lo, hi) = all.fold((u64::MAX, 0), |(lo, hi), x| (lo.min(x), hi.max(x)));
                    n += 1;
                    if e < lo || e > hi {
                        bad.push(format!("{}: {e} here, console {lo}-{hi}", k.0));
                    }
                }
            }
            let core = if fast { "fast core" } else { "interpreter" };
            assert!(n >= 40 && bad.is_empty(), "{name} ({core}), {n} lines:\n{}", bad.join("\n"));
        }
    }
}

/// An access to a TLB or cache array is fast or slow by how it issues, a slow one holds
/// the pipeline again later and keeps a window open in which a taken branch's target
/// waits and another array access is absorbed (`Bsc::array`, `Pipeline::issue`).
/// `hil/tests/fetch_queue`, `fetch_map`, `fetch_phase`, `array_align`, `mmu_detail` and
/// `itlb_timing`: every warm repeat of every line against the same repeat of the console's
/// runs (the second and third repeats of a line differ there with the bus clock's phase,
/// the same way in every run), on the interpreter and the fast core. The counts are what
/// the model reached on 2026-12-18 (the model before it: 715, 568, 168, 261, 505 and 302).
#[test]
fn array_accesses_are_fast_or_slow_as_on_the_console() {
    let probes: [(&str, &[&str], &[&str], usize, usize); 6] = [
        ("fetch_queue", &["F", "S", "B"], &["", "_2", "_3", "_4"], 1416, 1307),
        ("fetch_map", &["M"], &["", "_2", "_3", "_4"], 1120, 972),
        ("fetch_phase", &["P"], &["", "_2", "_3", "_4"], 336, 336),
        ("array_align", &["P", "L", "Q"], &[""], 512, 422),
        ("mmu_detail", &["A", "X"], &["", "_2", "_3", "_4"], 1098, 903),
        ("itlb_timing", &["I", "X"], &["", "_2", "_3", "_4"], 780, 417),
    ];
    for (name, prefixes, captures, of, least) in probes {
        let path = root().join(format!("hil/tests/{name}/{name}.elf"));
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("skipping: {} not built (make -C hil/tests/{name})", path.display());
            continue;
        };
        let elf = Elf::parse(&bytes).unwrap();
        let console: Vec<String> = captures.iter().map(|n| hw(&format!("{name}{n}.txt"))).collect();
        for fast in [false, true] {
            let mut m = Machine::new(Dreamcast::new());
            m.boot_dcload(&elf);
            if fast {
                m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
            }
            assert_eq!(m.run(2_000_000_000), Stop::Exit, "{name} did not exit; pc {:08x}", m.cpu.pc);
            let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
            let (mut n, mut exact) = (0, 0);
            for prefix in prefixes {
                let here = kernel_cycles(&out, prefix);
                let runs: Vec<_> = console.iter().map(|s| kernel_cycles(s, prefix)).collect();
                for (k, h) in &here {
                    for (i, e) in h.iter().enumerate().take(2) {
                        n += 1;
                        exact += runs.iter().any(|r| r.get(k).and_then(|v| v.get(i)) == Some(e)) as usize;
                    }
                }
            }
            let core = if fast { "fast core" } else { "interpreter" };
            eprintln!("{name} ({core}): {exact} of {n} repeats as on the console");
            assert_eq!(n, of, "{name} ({core}): repeats");
            assert!(exact >= least, "{name} ({core}): {exact} of {n} repeats as on the console, {least} before");
        }
    }
}

/// `hil/tests/timing_suite`'s jump kernels (`j_*`: a jump to a line the instruction cache
/// must fill, from each place in a line and after so many NOPs, lines that evict each
/// other, a target in the cache behind a fill), run alone (its filter file), against the
/// console's capture (`hil/hw/timing_suite.txt`): each kernel's cycles within 0.5%. A
/// target due just as a fill is over (`target_due`) is 2-3% in `j_pre6`.
#[test]
fn jumps_to_lines_not_in_the_cache_take_the_consoles_time() {
    let path = root().join("hil/tests/timing_suite/timing_suite.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (hil/timing_suite.sh builds it)", path.display());
        return;
    };
    // Where the program writes: `/pc` and the folder its build named (KOS takes the
    // `/pc` off), here under a folder of the test's own.
    let text = String::from_utf8_lossy(&bytes);
    let end = text.find("/timing_out.txt").expect("the output path in the program");
    let start = text[..end].rfind("/pc/").expect("the output path in the program") + 4;
    let dir = &text[start..end];
    let host = std::env::temp_dir().join(format!("accucast-tsj-{}", std::process::id()));
    let out = host.join(dir);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("filter.txt"), "j_\n").unwrap();
    let elf = Elf::parse(&bytes).unwrap();
    // (No controller, as `accucast run` has it: KOS polling one lands in the kernels.)
    let mut m = Machine::new(Dreamcast::new());
    m.dcload.root = Some(host.clone());
    m.boot_dcload(&elf);
    m.fast = Some(Box::new(accucast_core::sh4::fast::FastCore::new()));
    let stop = m.run(20_000_000_000);
    let got = std::fs::read_to_string(out.join("timing_out.txt")).unwrap_or_default();
    std::fs::remove_dir_all(&host).ok();
    assert_eq!(stop, Stop::Exit, "timing_suite did not exit; pc {:08x}", m.cpu.pc);
    let cycles = |s: &str| -> Vec<(String, u64)> {
        s.lines()
            .filter(|l| l.starts_with("TSJ "))
            .map(|l| {
                let (k, rest) = l.split_once(" e=").unwrap();
                (k.to_string(), rest.split(' ').next().unwrap().parse().unwrap())
            })
            .collect()
    };
    let (here, console) = (cycles(&got), cycles(&hw("timing_suite.txt")));
    assert!(here.len() == console.len() && here.len() == 76, "{} kernels here, {} on the console", here.len(), console.len());
    let bad: Vec<_> = here
        .iter()
        .zip(&console)
        .filter(|((_, e), (_, c))| (*e as f64 / *c as f64 - 1.0).abs() > 0.005)
        .map(|((k, e), (_, c))| format!("{k}: {e} here, {c} on the console"))
        .collect();
    assert!(bad.is_empty(), "jump kernels:\n{}", bad.join("\n"));
}
