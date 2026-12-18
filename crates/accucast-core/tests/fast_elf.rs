//! The fast core on the console programs: each KOS ELF
//! in `hil/tests/*` booted as dcload-ip starts it, once on the interpreter and once with
//! the fast core, a million steps at a time; after each, the CPU, the clock, the
//! pipeline's state and events, the caches' counts, the console output and RAM must
//! agree, and both must stop the same way at the same step.
//!
//! The ELFs are build products and not committed: `DC_ELF_DIR` (default `hil/tests` of
//! this repository) is where they are looked for; a missing one is skipped with a note.
//! `FAST_ELF` picks suites (comma-separated), `FAST_ELF_STEPS` caps each run (default
//! 60 million steps), `FAST_ELF_FINE=<step>,<chunk>` compares every `chunk` steps from
//! `step` on.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_core::maple::controller::{Controller, PadState};
use accucast_core::memmap::Dreamcast;
use accucast_core::rtc::Rtc;
use accucast_core::sh4::fast::FastCore;
use accucast_core::sh4::Bus;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn elf_dir() -> PathBuf {
    std::env::var("DC_ELF_DIR").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/tests"))
}

fn machine(elf: &Elf, fast: bool) -> Machine<Dreamcast> {
    let mut m = Machine::new(Dreamcast::new());
    let (controller, handle) = Controller::new();
    handle.set(PadState::default());
    m.mem().maple.ports[0] = Some(Box::new(controller));
    m.mem().rtc = Rtc::new((1_795_737_600 + accucast_core::rtc::UNIX_DELTA) as u32);
    m.boot_dcload(elf);
    if fast {
        let mut f = FastCore::new();
        // FAST_CORE=block: the block interpreter alone; generated code otherwise.
        f.jit = std::env::var("FAST_CORE").map_or(true, |v| v != "block");
        // FAST_EVENTS=all: generated code counts the events with no counter running too,
        // and the event totals are compared; otherwise the counters' values are.
        f.always_count = all_events();
        m.fast = Some(Box::new(f));
    }
    m
}

fn all_events() -> bool {
    std::env::var("FAST_EVENTS").is_ok_and(|v| v == "all")
}

fn differ(a: &mut Machine<Dreamcast>, b: &mut Machine<Dreamcast>) -> Option<String> {
    let mut d = Vec::new();
    if format!("{:?}", a.cpu) != format!("{:?}", b.cpu) {
        d.push(format!("cpu:\n  ref  {:x?}\n  fast {:x?}", a.cpu, b.cpu));
    }
    if (a.steps, a.cycles, a.slept) != (b.steps, b.cycles, b.slept) {
        d.push(format!("steps/cycles/slept: ref {:?} fast {:?}", (a.steps, a.cycles, a.slept), (b.steps, b.cycles, b.slept)));
    }
    let (pa, pb) = (&a.pipe, &b.pipe);
    if (pa.cycle(), pa.held()) != (pb.cycle(), pb.held()) || pa.carry() != pb.carry() || pa.fetch_state() != pb.fetch_state() {
        d.push(format!("pipeline: ref {} {} {:?} fast {} {} {:?}", pa.cycle(), pa.held(), pa.carry(), pb.cycle(), pb.held(), pb.carry()));
    }
    // (Generated code counts events only while a counter runs, so the totals, and a
    // counter's total when it started, are the interpreter's only with FAST_EVENTS=all.)
    let (ea, eb) = (pa.event_totals(), pb.event_totals());
    if all_events() && ea != eb {
        let e: Vec<_> = (0..64).filter(|&m| ea[m] != eb[m]).map(|m| (m, ea[m], eb[m])).collect();
        d.push(format!("events (mode, ref, fast): {e:x?}"));
    }
    if a.bus.stats != b.bus.stats {
        d.push(format!("cache stats:\n  ref  {:?}\n  fast {:?}", a.bus.stats, b.bus.stats));
    }
    if all_events() && format!("{:?}", pa.pmu) != format!("{:?}", pb.pmu) {
        d.push(format!("counters: ref {:?} fast {:?}", pa.pmu, pb.pmu));
    }
    let (ca, cb) = (pa.counter_values(&a.bus.perf()), pb.counter_values(&b.bus.perf()));
    if ca != cb {
        d.push(format!("counter values: ref {ca:?} fast {cb:?}"));
    }
    if a.bus.ic[..] != b.bus.ic[..] || a.bus.oc[..] != b.bus.oc[..] {
        d.push("cache contents".into());
    }
    if a.bus.sq != b.bus.sq || a.bus.ccr() != b.bus.ccr() {
        d.push("store queues or CCR".into());
    }
    // The fetch the bus last heard of is scratch, set afresh by every fetch that can use it.
    let (mut sa, sb) = (a.bus.bsc.clone(), b.bus.bsc.clone());
    (sa.fetch, sa.fetch_target) = (sb.fetch, sb.fetch_target);
    if format!("{sa:?}") != format!("{sb:?}") {
        d.push(format!("bus:\n  ref  {sa:?}\n  fast {sb:?}"));
    }
    if a.mem().vram.as_bytes() != b.mem().vram.as_bytes() {
        d.push("video memory".into());
    }
    if a.dcload.console != b.dcload.console {
        d.push("console output".into());
    }
    if a.mem().ram != b.mem().ram {
        let (ra, rb) = (&a.bus.mem.mem.ram, &b.bus.mem.mem.ram);
        let i = (0..ra.len()).find(|&i| ra[i] != rb[i]).unwrap();
        d.push(format!("RAM from {:#x}", 0x0C00_0000 + i));
    }
    (!d.is_empty()).then(|| d.join("\n"))
}

/// Run `suite` on both cores; `Ok` with the times, or where they part.
fn compare(suite: &str, cap: u64) -> Option<Result<(Duration, Duration, u64, String), String>> {
    let path = elf_dir().join(suite).join(format!("{suite}.elf"));
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built", path.display());
        return None;
    };
    let elf = Elf::parse(&bytes).unwrap();
    // FAST_ONLY=<core>: that core alone (`ref`, or the fast core in its mode), timed, for
    // measuring and profiling it.
    if let Ok(core) = std::env::var("FAST_ONLY") {
        let mut b = machine(&elf, core != "ref");
        if let Some(f) = &mut b.fast {
            f.jit = core != "block";
        }
        let t = Instant::now();
        let s = b.run(cap);
        let d = t.elapsed();
        let stats = b.fast.as_ref().map(|f| format!("{:?}", f.stats)).unwrap_or_default();
        return Some(Ok((Duration::ZERO, d, b.steps, format!("{s:?}; {} insns, {} cycles awake ({} asleep), {:.1} MIPS; {stats}", b.cpu.insns, b.cycles - b.slept, b.slept, b.cpu.insns as f64 / d.as_secs_f64() / 1e6))));
    }
    let (mut a, mut b) = (machine(&elf, false), machine(&elf, true));
    let (mut ta, mut tb) = (Duration::ZERO, Duration::ZERO);
    // FAST_ELF_FINE=<step>,<chunk>: from that step on, compare every `chunk` steps (to
    // find where a difference starts).
    let fine: Option<(u64, u64)> = std::env::var("FAST_ELF_FINE").ok().and_then(|v| v.split_once(',').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))));
    let mut done = 0;
    loop {
        let chunk = match fine {
            Some((from, small)) if done >= from => small,
            Some((from, _)) => (from - done).min(1_000_000),
            None => 1_000_000,
        };
        let t = Instant::now();
        let sa = a.run(chunk.min(cap - done));
        ta += t.elapsed();
        let t = Instant::now();
        let sb = b.run(chunk.min(cap - done));
        tb += t.elapsed();
        done = a.steps;
        if sa != sb {
            return Some(Err(format!("{suite}: stopped {sa:?} on the interpreter, {sb:?} on the fast core, at step {done}")));
        }
        if let Some(e) = differ(&mut a, &mut b) {
            return Some(Err(format!("{suite}: differs by step {done} (pc {:08x}):\n{e}", a.cpu.pc)));
        }
        if sa != Stop::Limit || done >= cap {
            let st = b.fast.as_ref().unwrap().stats;
            return Some(Ok((ta, tb, done, format!("{sa:?}; {st:?}"))));
        }
    }
}

#[test]
fn fast_core_runs_the_console_programs_as_the_interpreter() {
    let all = [
        "exc_suite", "cache_suite", "dma_suite", "sq_suite", "clock_read", "pad_read", "cpu_id", "port_read", "insn_fuzz", "fp_sweep", "timing_suite", "tri_textured",
        "pvr_suite", "ta_limits", "vmu_rw", "reboot_time", "flash_dump", "gd_probe", "gd_dump", "bba_probe", "bba_link", "fpwork", "gamework",
        // The TLB and cache arrays' accesses, which the fast core hands to the interpreter (`Bsc::array`).
        "fetch_queue", "fetch_map", "fetch_phase", "array_align", "mmu_detail", "itlb_timing", "fill_target", "fetch_early", "fetch_hold",
    ];
    let chosen = std::env::var("FAST_ELF").ok();
    let cap = std::env::var("FAST_ELF_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(60_000_000u64);
    let mut fails = Vec::new();
    for suite in all {
        if chosen.as_ref().is_some_and(|c| !c.split(',').any(|x| x == suite)) {
            continue;
        }
        match compare(suite, cap) {
            None => {}
            Some(Ok((ta, tb, steps, how))) => eprintln!(
                "{suite}: {steps} steps alike; interpreter {:.2} s, fast core {:.2} s ({:.1}x); {how}",
                ta.as_secs_f64(),
                tb.as_secs_f64(),
                ta.as_secs_f64() / tb.as_secs_f64()
            ),
            Some(Err(e)) => {
                eprintln!("{e}");
                fails.push(suite);
            }
        }
    }
    assert!(fails.is_empty(), "differ: {fails:?}");
}
