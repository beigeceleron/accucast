//! `run`: a program built for `dc-tool -x` (a KOS ELF) started as dcload-ip would start
//! it, after the boot ROM or with its syscalls served in Rust, then a report of where it
//! stopped; and the files the core experiments take from a run (`--snapshot`, `--record`).

use anyhow::{Context, Result};
use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;

use crate::boot::run_under_gdb;
use crate::cli::{ConsoleArgs, RunArgs};
use crate::console::{self, drive, drive_profile, new_machine, play_input, plug_maple, read_bios, read_flash, save_vmu, write_ram, write_wav};

/// Steps the boot ROM gets to reach its first GD-ROM call.
const ROM_STEPS: u64 = 200_000_000;

/// `pc`, with the ELF's symbol it falls in and how far into it.
pub(crate) fn name(elf: &Elf, pc: u32) -> String {
    match elf.symbolize(pc) {
        Some((s, off)) => format!("{pc:08x} {}+{off:#x}", s.name),
        None => format!("{pc:08x}"),
    }
}

/// `run`: the program in `a.elf` started as dcload-ip would start it, on the core `core`.
pub(crate) fn run(core: &str, a: RunArgs) -> Result<()> {
    let ports = a.console.ports()?;
    let gdb = a.gdb.port();
    let record = a.record.map(|p| (p, a.record_from));
    let RunArgs { elf, console: ConsoleArgs { bios, disc, drive: drive_name, flash, .. }, rom_boot, pc_root, max_steps, trace, block_stats, snapshot, audio, dump_ram, input, .. } = a;
    let (path, bios, flash, profile) = (&elf, &bios, &flash, drive_profile(&drive_name));
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let elf = Elf::parse(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    let image = read_bios(bios)?;
    let mut m = new_machine(core)?;
    if m.fast.is_some() && (trace > 0 || record.is_some()) {
        // Both watch every step, which only the reference core hands out.
        say!("--trace and --record watch every step: running on the reference core");
        m.fast = None;
    }
    m.mem().dc.load_rom(&image);
    let (card, pad_of) = plug_maple(&mut m, &ports)?;
    if let Some(p) = &input {
        if !play_input(&mut m, p, pad_of)?.is_empty() {
            anyhow::bail!("{}: save lines are for `boot`", p.display());
        }
    }
    m.dcload.root = pc_root;
    m.dcload.echo = true;
    if rom_boot {
        m.mem().dc.gdrom = drive(&disc.unwrap_or_else(crate::options::default_disc), profile)?;
        m.mem().dc.load_flash(&read_flash(flash)?);
        // The boot ROM runs from reset until it looks for a disc; then the program starts
        // as dcload-ip would start it, with the ROM's own syscalls in RAM.
        let t_rom = std::time::Instant::now();
        match m.boot_rom(ROM_STEPS) {
            Stop::GdromCall => {}
            s => anyhow::bail!("the boot ROM stopped before it looked for a disc: {s:x?} at {:08x} after {} steps", m.cpu.pc, m.steps),
        }
        say!("boot ROM: {} steps, {} cycles to its first GD-ROM call ({:.1} s)", m.steps, m.cycles, t_rom.elapsed().as_secs_f64());
        m.steps = 0;
        m.start_dcload(&elf);
    } else {
        m.boot_dcload(&elf);
    }
    if block_stats {
        m.pipe.track_blocks();
    }

    let mut exceptions = Vec::new();
    // The last `trace` PCs, in a ring: `at` is the oldest once it has gone round.
    let mut ring = vec![0u32; trace];
    let (mut at, mut wrapped) = (0, false);
    let t0 = std::time::Instant::now();
    // An exception or interrupt a step took: the CPU at its vector with SR.BL set.
    let note = |c: &accucast_core::sh4::Cpu, steps: u64, exceptions: &mut Vec<_>| {
        let vec = c.pc.wrapping_sub(c.vbr);
        if c.sr & accucast_core::sh4::sr::BL != 0 && matches!(vec, 0x100 | 0x400 | 0x600) && exceptions.len() < 64 {
            exceptions.push((steps, vec, c.expevt, c.intevt, c.spc, c.tea));
        }
    };
    // Before each step: the trace, and what the step before took.
    let mut first = true;
    // With a start step, the program runs there first (the same state `--max-steps` that
    // many would stop in, for `--snapshot`), then records, with every load from outside
    // RAM logged.
    let mut max_steps = max_steps.unwrap_or(u64::MAX);
    // The clock at the start of the recording: interrupt times are written from it (a
    // replay's clock starts at 0 there).
    let mut irq_base = 0;
    if let Some((_, from)) = &record {
        if *from > 0 {
            m.run_with(*from, |_, _| {});
            max_steps = max_steps.saturating_sub(*from);
        }
        m.bus.io_log = Some(Vec::new());
        m.irq_log = Some(Vec::new());
        irq_base = m.cycles;
    }
    let mut runs = record.as_ref().map(|_| Runs::default());
    let observe = |c: &accucast_core::sh4::Cpu, steps: u64| {
        if let Some(r) = &mut runs {
            r.observe(c);
        }
        if !first {
            note(c, steps, &mut exceptions);
        }
        first = false;
        if trace > 0 {
            ring[at] = c.pc;
            at += 1;
            if at == trace {
                (at, wrapped) = (0, true);
            }
        }
    };
    if audio.is_some() {
        m.mem().dc.aica.record_audio();
    }
    let stop = run_under_gdb(&mut m, gdb, max_steps, observe)?;
    if let Some(p) = &audio {
        let t = m.cycles;
        let samples = m.mem().dc.aica.take_audio(t);
        write_wav(p, &samples)?;
        say!("audio: {} samples ({:.2} s) to {}", samples.len(), samples.len() as f64 / 44100.0, p.display());
    }
    if let Some(p) = &dump_ram {
        write_ram(&mut m, p)?;
    }
    let last: Vec<u32> = if wrapped { ring[at..].iter().chain(&ring[..at]).copied().collect() } else { ring[..at].to_vec() };
    if stop == Stop::Limit {
        note(&m.cpu, m.steps, &mut exceptions);
    }
    let secs = t0.elapsed().as_secs_f64();
    if let Some(path) = &snapshot {
        write_snapshot(&mut m, path)?;
    }
    if let (Some((path, _)), Some(runs)) = (&record, &runs) {
        runs.write(&mut m, path, irq_base)?;
    }
    save_vmu(&card, &ports)?;

    say!("\n--- stopped: {stop:x?} after {} steps, {} instructions ({:.1} MIPS)",
        m.steps, m.cpu.insns, m.cpu.insns as f64 / secs / 1e6);
    if let Some(b) = m.pipe.block_stats() {
        say_block_stats(&b);
    }
    say!("ccr {:08x} cache {:?}", m.bus.ccr(), m.bus.stats);
    say!("pc {}  pr {}", name(&elf, m.cpu.pc), name(&elf, m.cpu.pr));
    say!("sr {:08x} vbr {:08x} r15 {:08x} sleeping {}", m.cpu.sr, m.cpu.vbr, m.cpu.r[15], m.cpu.sleeping);
    if !last.is_empty() {
        say!("last {} pcs:", last.len());
        for pc in &last {
            say!("  {}", name(&elf, *pc));
        }
    }
    if !exceptions.is_empty() {
        say!("exceptions and interrupts (first {}):", exceptions.len());
        for (step, vec, expevt, intevt, spc, tea) in &exceptions {
            let code = if *vec == 0x600 { format!("intevt {intevt:03x}") } else { format!("expevt {expevt:03x}") };
            say!("  step {step:>10} vbr+{vec:03x} {code} tea {tea:08x} spc {}", name(&elf, *spc));
        }
    }
    console::say_unmodelled(&mut m);
    Ok(())
}

/// `--snapshot`: the CPU's registers, system RAM as the CPU sees it, then QACR0 and QACR1,
/// to `path`.
fn write_snapshot(m: &mut Machine<System>, path: &std::path::Path) -> Result<()> {
    use accucast_core::sh4::Bus;
    let c = &m.cpu;
    let mut out: Vec<u8> = Vec::new();
    let words: Vec<u32> = c.r.iter().chain(&c.r_bank).copied()
        .chain([c.pc, c.pr, c.gbr, c.vbr, c.ssr, c.spc, c.sgr, c.dbr, c.mach, c.macl, c.sr, c.fpscr, c.fpul])
        .chain(c.fp.iter().flatten().copied())
        .collect();
    for w in words {
        out.extend(w.to_le_bytes());
    }
    out.extend(console::ram(m));
    // Then QACR0 and QACR1: where the store queues send their data.
    for a in [0xFF00_0038u32, 0xFF00_003C] {
        out.extend(m.bus.read32(a).to_le_bytes());
    }
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
    say!("snapshot at step {} written", m.steps);
    Ok(())
}

/// What `--record` writes: the runs of consecutive instruction addresses the program
/// executed, watched step by step.
#[derive(Default)]
struct Runs {
    /// (first pc, count).
    runs: Vec<(u32, u32)>,
    /// R15 at the start of each run, for checking a replay against the run.
    r15: Vec<u32>,
    /// The PC the last step started at, the instruction count then and R15: it ran an
    /// instruction there if the count has moved.
    pending: Option<(u32, u64, u32)>,
}

impl Runs {
    /// Before each step: the CPU `c`.
    fn observe(&mut self, c: &accucast_core::sh4::Cpu) {
        if let Some((at, n0, r15)) = self.pending.take()
            && c.insns > n0
        {
            // A delayed branch runs its slot in the same step.
            let k = (c.insns - n0) as u32;
            match self.runs.last_mut() {
                Some((pc, n)) if pc.wrapping_add(2 * *n) == at => *n += k,
                _ => {
                    self.runs.push((at, k));
                    self.r15.push(r15);
                }
            }
        }
        self.pending = Some((c.pc, c.insns, c.r[15]));
    }

    /// The runs and the code they ran to `path`; beside it `.r15`, `.irq` (interrupt times
    /// from `irq_base`, the clock where the recording started) and `.io`.
    fn write(&self, m: &mut Machine<System>, path: &std::path::Path, irq_base: u64) -> Result<()> {
        use accucast_core::sh4::Bus;
        let mut code = std::collections::BTreeMap::new();
        for &(pc, n) in &self.runs {
            for i in 0..n {
                let a = pc.wrapping_add(2 * i);
                code.entry(a).or_insert_with(|| m.bus.read16(a));
            }
        }
        let mut out = Vec::new();
        out.extend((code.len() as u32).to_le_bytes());
        for (a, w) in &code {
            out.extend(a.to_le_bytes());
            out.extend(w.to_le_bytes());
        }
        out.extend((self.runs.len() as u32).to_le_bytes());
        for (pc, n) in &self.runs {
            out.extend(pc.to_le_bytes());
            out.extend(n.to_le_bytes());
        }
        std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
        let io = m.bus.io_log.take().unwrap_or_default();
        let bytes: Vec<u8> = io.iter().flat_map(|(a, v)| a.to_le_bytes().into_iter().chain(v.to_le_bytes())).collect();
        let r15: Vec<u8> = self.r15.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(path.with_extension("r15"), r15)?;
        // When each interrupt taken was first found pending (`Machine::irq_log`), from the
        // start of the recording.
        let irq: Vec<u8> = m.irq_log.take().unwrap_or_default().iter().flat_map(|&(t, spc)| (t - irq_base).to_le_bytes().into_iter().chain((spc as u64).to_le_bytes())).collect();
        std::fs::write(path.with_extension("irq"), irq)?;
        let iop = path.with_extension("io");
        std::fs::write(&iop, bytes).with_context(|| format!("writing {}", iop.display()))?;
        say!("{} loads from outside RAM logged to {}", io.len(), iop.display());
        say!("recorded {} runs, {} instructions, {} distinct addresses",
            self.runs.len(), self.runs.iter().map(|r| r.1 as u64).sum::<u64>(), code.len());
        Ok(())
    }
}

/// `--block-stats`: how much of the program's time its blocks decide on their own.
fn say_block_stats(b: &accucast_core::sh4::timing::BlockStats) {
    let awake = b.total - b.idle;
    let pct = |n: u64| 100.0 * n as f64 / awake as f64;
    let carried = awake as i64 - (b.fixed + b.held + b.starved + b.entry) as i64;
    say!("{} blocks of {:.2} instructions; {} cycles awake, {} asleep",
        b.blocks, b.instructions as f64 / b.blocks.max(1) as f64, awake, b.idle);
    say!("  the blocks from an empty pipeline {:>13} {:6.2}%", b.fixed, pct(b.fixed));
    say!("  bus holds                         {:>13} {:6.2}%  (instruction-cache misses {:.2}%)",
        b.held, pct(b.held), pct(b.fetch));
    say!("  code with no cache                {:>13} {:6.2}%", b.starved, pct(b.starved));
    say!("  exception and interrupt entry     {:>13} {:6.2}%", b.entry, pct(b.entry));
    say!("  carried from block to block       {:>13} {:6.2}%", carried, 100.0 * carried as f64 / awake as f64);
    say!("  of {} blocks with nothing else in them, {} ({:.2}%) took other than their own cycles: {} more, {} fewer",
        b.compared, b.differ, 100.0 * b.differ as f64 / b.compared.max(1) as f64, b.more, b.fewer);
}
