//! `boot`, and every boot the window makes: the console powered on with its boot ROM and
//! run, as fast as the host goes or in real time, then a report of where it stopped.

use anyhow::Result;
use accucast_core::dcload::Kind;
use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use anyhow::Context;
use accucast_pvr::system::System;

use crate::cli::Dev;
use crate::console::{BBA_MAC, drive, drive_profile, new_machine, play_input, plug_maple, read_bios, read_flash, read_state, save_flash, save_vmu, write_ram, write_state, write_wav};
use crate::options::Options;
use crate::recording::{self, flush_input, record_input_to, stop_input};
use crate::{gdb, interrupt, live, log, net, perf, present, regs, video, vmu};

/// Run the machine for at most `max_steps`, under GDB first if a port is given (the
/// observer then sees only what runs after GDB detaches).
pub(crate) fn run_under_gdb(m: &mut Machine<System>, gdb: Option<(u16, u64)>, max_steps: u64, observe: impl FnMut(&accucast_core::sh4::Cpu, u64)) -> Result<Stop> {
    if let Some((port, from)) = gdb {
        if from > 0 {
            let stop = m.run(from);
            if stop != Stop::Limit {
                return Ok(stop);
            }
        }
        match gdb::serve(m, port)? {
            gdb::End::Machine(s) => return Ok(s),
            gdb::End::Killed => return Ok(Stop::Limit),
            gdb::End::Detached => {}
        }
    }
    if m.fast.is_some() {
        return Ok(m.run(max_steps));
    }
    Ok(m.run_with(max_steps, observe))
}

/// [`run_under_gdb`] with no GDB, and `program` started when the boot ROM gets to where it
/// would look for a disc ([`Machine::stop_at_gdrom`]). (With none, a state from such a boot
/// was loaded into another: the ROM goes on to the disc.)
fn run_program(m: &mut Machine<System>, program: Option<&Elf>, max_steps: u64, mut observe: impl FnMut(&accucast_core::sh4::Cpu, u64)) -> Result<Stop> {
    let from = m.steps;
    loop {
        let left = max_steps.saturating_sub(m.steps - from);
        let stop = run_under_gdb(m, None, left, &mut observe)?;
        if stop != Stop::GdromCall {
            return Ok(stop);
        }
        start_program(m, program);
    }
}

/// The boot ROM is at its first GD-ROM call: enter `program` as dcload would.
fn start_program(m: &mut Machine<System>, program: Option<&Elf>) {
    m.stop_at_gdrom = false;
    if let Some(elf) = program {
        say!("boot ROM done at {:.4} s console: starting the program", seconds_of(m.cycles));
        m.start_dcload(elf);
    }
}

fn seconds_of(cycles: u64) -> f64 {
    cycles as f64 / accucast_core::spg::CPU_HZ as f64
}

/// Keep the lines the console has said since the last time: down its serial port, and to
/// dcload's console. With `all`, the ones still open too.
fn take_output(m: &mut Machine<System>, all: bool) {
    for (at, line) in m.bus.mem.scif.take_lines(all) {
        log::serial(seconds_of(at), &line);
    }
    for (at, line) in m.dcload.take_lines(all) {
        log::program(seconds_of(at), &line);
    }
}

/// How `program` ended, in a few words; `None` if it was not by itself.
fn ending(program: &Elf, stop: Stop, exit_code: Option<u32>) -> Option<String> {
    Some(match stop {
        Stop::Limit => return None,
        Stop::Exit => tr!("note.program_exited", code = exit_code.unwrap_or(0) as i32),
        Stop::Returned => tr!("note.program_returned").into(),
        Stop::DcloadException { expevt, spc, .. } => tr!("note.program_stopped", why = format_args!("exception {expevt:03x} at {}", crate::run::name(program, spc))),
        s => tr!("note.program_stopped", why = format_args!("{s:x?}")),
    })
}

/// The process's exit code for a run without the window that was started with `--elf`: the
/// program's own (what a shell keeps of it), 0 if it went back to dcload or was stopped by a limit
/// given, 1 if the console could not go on.
fn exit_code(stop: Stop, program: Option<u32>) -> u8 {
    match stop {
        Stop::Exit => program.unwrap_or(0) as u8,
        Stop::Returned | Stop::Limit => 0,
        _ => 1,
    }
}

/// Power the console on with `o` and run it: as fast as it goes, or in real time with
/// `live` (whose commands then end it). Returns what the process is to exit with, if this
/// run is all it does.
pub(crate) fn boot(o: &Options, dev: &Dev, mut live: Option<live::Live<Machine<System>>>) -> Result<u8> {
    let Dev { max_steps, seconds, trace, ref dump_ram, ref audio, gdb, stop_at, ref input, ref record_input, phases, ref load_state, ref save_state } = *dev;
    // A recording to play is its own script, state and phases.
    let (input, load_state, phases) = match &o.replay {
        Some(r) => (Some(&r.input), r.state.as_ref(), r.phases),
        None => (input.as_ref(), load_state.as_ref(), phases),
    };
    let _ = recording::PHASES.set(phases);
    let program = match &o.program {
        Some(p) => {
            let bytes = std::fs::read(&p.elf).with_context(|| format!("reading {}", p.elf.display()))?;
            Some(Elf::parse(&bytes).with_context(|| format!("{} is not a program for the Dreamcast", p.elf.display()))?)
        }
        None => None,
    };
    let image = read_bios(&o.bios)?;
    let mut m = new_machine(&o.core)?;
    let (refresh_phase, aica_phase) = phases;
    if refresh_phase != 0 {
        m.bus.bsc.set_refresh_phase(refresh_phase);
    }
    if aica_phase != 0 {
        m.mem().dc.aica.inspect(move |c| c.power_on = aica_phase);
    }
    if let Some(unix) = o.clock {
        m.mem().dc.rtc = accucast_core::rtc::Rtc::new((unix + accucast_core::rtc::UNIX_DELTA) as u32);
    }
    let (card, mut pad_of) = plug_maple(&mut m, &o.ports)?;
    if live.is_some() {
        vmu::booted(&o.ports);
    }
    if let Some(pads) = live.as_ref().and_then(|l| l.pads.clone()) {
        crate::console::drive_pads(&mut m, pads, &mut pad_of);
    }
    let mut saves = match input {
        Some(p) => play_input(&mut m, p, pad_of)?,
        None => Vec::new(),
    };
    m.mem().dc.load_rom(&image);
    let mut sound = None;
    let mut shown: Vec<Box<dyn accucast_core::display::Display>> = Vec::new();
    let mut area = accucast_core::display::Area::Image;
    if let Some(v) = &o.video {
        let rec = video::Recorder::new(v)?;
        sound = Some(rec.audio());
        m.mem().dc.aica.record_audio();
        if v.border {
            area = accucast_core::display::Area::Raster;
        }
        say!("recording what the console shows and plays to {} ({})", v.path.display(), rec.summary);
        shown.push(Box::new(rec));
    }
    if audio.is_some() && sound.is_none() {
        sound = Some(Default::default());
        m.mem().dc.aica.record_audio();
    }
    // A live run's sound as it is made: taken after each slice, and kept for a recording
    // too if there is one.
    let speaker = live.as_mut().and_then(|l| l.sound.take());
    if speaker.is_some() && sound.is_none() {
        m.mem().dc.aica.record_audio();
    }
    shown.extend(live.as_mut().and_then(|l| l.display.take()));
    shown.extend(present::scan_log()?);
    if !shown.is_empty() {
        m.mem().dc.show(Box::new(present::Fanout(shown)), area);
    }
    m.mem().dc.gdrom = match &o.disc {
        Some(disc) => drive(disc, drive_profile(&o.drive))?,
        None => {
            let mut g = accucast_core::gdrom::Gdrom::new(None);
            g.profile = drive_profile(&o.drive);
            g
        }
    };
    m.mem().dc.load_flash(&read_flash(&o.flash)?);
    // ACCUCAST_EXTRA_DEADLINE=N: a device deadline every N cycles besides the devices'
    // own. It must change nothing; this is for hunting what does.
    if let Some(k) = std::env::var("ACCUCAST_EXTRA_DEADLINE").ok().and_then(|v| v.parse().ok()) {
        m.mem().dc.extra_deadline = Some(k);
    }
    if let Some(host) = o.net {
        let cable = net::start(host)?;
        if cable.relayed {
            say!("Broadband Adapter: the console is at {host} (dc-tool-ip -t {host}); 10.0.2.15 on its LAN");
        } else {
            say!("Broadband Adapter: another program (another accucast?) is listening at {host}, so host programs do not reach this console; --net ADDR gives it an address of its own");
        }
        m.mem().dc.bba = Some(accucast_core::bba::Bba::new(BBA_MAC, Some(Box::new(cable))));
    }
    if let Some(p) = &o.program {
        m.stop_at_gdrom = true;
        m.dcload.kind = if p.dcload { Kind::Serial } else { Kind::Unattended };
        m.dcload.echo = true;
        if p.dcload {
            let root = p.pc_root();
            say!("program: {} (its /pc is {})", p.elf.display(), root.display());
            m.dcload.root = Some(root);
        } else {
            say!("program: {} (with no dcload)", p.elf.display());
        }
    }
    // (The state says whether the program is still to be started.)
    if let Some(p) = load_state {
        read_state(&mut m, p)?;
    }
    saves.retain(|s| s.0 > m.cycles);
    if let Some(p) = record_input {
        say!("{}", record_input_to(&mut m, p, o)?);
    }
    if !saves.is_empty() && seconds.is_none() && live.is_none() && (max_steps.is_some() || gdb.is_some()) {
        anyhow::bail!("the input's save lines do not go with --max-steps or --gdb, unless with --seconds");
    }
    let mut jumps = Jumps::new(trace);
    let t0 = std::time::Instant::now();
    let observe = |c: &accucast_core::sh4::Cpu, steps: u64| jumps.observe(c, steps);
    // With no end given it goes on until the machine stops, a slice at a time, so that what
    // the program says shows as it comes.
    let seconds = seconds.or((live.is_some() || (max_steps.is_none() && gdb.is_none())).then_some(f64::INFINITY));
    let max_steps = max_steps.unwrap_or(u64::MAX);
    // The debugger gets a program at its entry.
    let mut early = None;
    if gdb.is_some() {
        while m.stop_at_gdrom && early.is_none() {
            match m.run(max_steps) {
                Stop::GdromCall => start_program(&mut m, program.as_ref()),
                s => early = Some(s),
            }
        }
    }
    m.cpu.watch_exc = stop_at;
    let stop = match seconds {
        _ if early.is_some() => early.unwrap(),
        None if stop_at.is_some() && gdb.is_some() => {
            // At full speed to the exception, then the debugger.
            let stop = m.run(max_steps);
            take_output(&mut m, true);
            match stop {
                Stop::Exception { code, pc, tea } => {
                    m.before_exception();
                    m.cpu.watch_exc = None;
                    say!("exception {code:03x} at {pc:08x} (address {tea:08x}) after {} steps, {:.4} s: the CPU is as before that instruction", m.steps, m.cycles as f64 / accucast_core::spg::CPU_HZ as f64);
                    run_under_gdb(&mut m, gdb.map(|(port, _)| (port, 0)), max_steps, observe)?
                }
                s => s,
            }
        }
        None if gdb.is_some() => run_under_gdb(&mut m, gdb, max_steps, observe)?,
        None => run_program(&mut m, program.as_ref(), max_steps, observe)?,
        Some(s) => run_for(&mut m, program.as_ref(), s, &mut live, &mut saves, &speaker, &sound, t0, observe)?,
    };
    let secs = t0.elapsed().as_secs_f64();
    take_output(&mut m, true);
    // How the program ended, for the window (a run ended by its commands says nothing).
    if let (Some(l), Some(elf)) = (&live, &program)
        && let Some(note) = ending(elf, stop, m.dcload.exit_code)
    {
        l.status.say(live::Said { note, message: None });
    }
    // Where a run the window shows stopped: its registers as it left them.
    if live.is_some() {
        regs::publish(regs::Registers::of(&mut m));
        vmu::publish_all(&mut m);
    }
    if let Some(p) = save_state {
        write_state(&mut m, p)?;
    }
    if let Some(note) = stop_input(&mut m) {
        say!("{note}");
    }
    // A program that ended as it should has said what it had to; anything else gets the
    // whole report.
    let done = program.is_some() && matches!(stop, Stop::Exit | Stop::Returned);
    if !done {
        say!("host time, the whole run:");
        perf::Counters::now(&mut m, t0).report(&perf::Counters::default());
        if let Some(f) = &m.fast {
            say!("  fast core: {:?}", f.stats);
        }
    }
    if let Some(sound) = &sound {
        let t = m.cycles;
        // (Added to what a live run's speaker took along the way.)
        let rest = m.mem().dc.aica.take_audio(t);
        sound.lock().unwrap().extend(rest);
        if let Some(p) = audio {
            let samples = sound.lock().unwrap();
            write_wav(p, &samples)?;
            say!("audio: {} samples ({:.2} s) to {}", samples.len(), samples.len() as f64 / 44100.0, p.display());
        }
    }
    if let Some(p) = dump_ram {
        write_ram(&mut m, p)?;
    }
    if done {
        let how = match (stop, m.dcload.exit_code) {
            (Stop::Exit, Some(c)) => format!("exited with code {}", c as i32),
            _ => "returned".into(),
        };
        say!("the program {how} at {:.4} s console ({secs:.1} s here)", seconds_of(m.cycles));
    } else {
        report(&mut m, stop, secs, &jumps);
        if let Some(elf) = &program {
            say!("in the program: pc {}, pr {}", crate::run::name(elf, m.cpu.pc), crate::run::name(elf, m.cpu.pr));
            if let Stop::DcloadException { expevt, spc, .. } = stop {
                say!("exception {expevt:03x} at {}", crate::run::name(elf, spc));
            }
        }
        report_devices(&mut m);
    }
    if let Some((path, host)) = &m.dcload.lost {
        say!("the program looked for /pc{path}, and there is no folder {}: --pc-root DIR says which folder its /pc is", host.parent().unwrap_or(host).display());
    }
    save_flash(m.mem(), o)?;
    save_vmu(&card, &o.ports)?;
    Ok(match program {
        _ if interrupt::asked() => 130,
        Some(_) => exit_code(stop, m.dcload.exit_code),
        None => 0,
    })
}

/// Run the console to `seconds` of its own time (or with `live`, until its commands end
/// the run, or without a window, Ctrl-C), a slice at a time: after each, the input's `saves` due written, the input
/// recording's file and the sound brought up to date, what the window shows published,
/// the serial port's lines logged, and every few console seconds the host's time.
#[allow(clippy::too_many_arguments)]
fn run_for(
    m: &mut Machine<System>,
    program: Option<&Elf>,
    seconds: f64,
    live: &mut Option<live::Live<Machine<System>>>,
    saves: &mut Vec<(u64, std::path::PathBuf)>,
    speaker: &Option<live::SoundQueue>,
    sound: &Option<video::Audio>,
    t0: std::time::Instant,
    mut observe: impl FnMut(&accucast_core::sh4::Cpu, u64),
) -> Result<Stop> {
    let hz = accucast_core::spg::CPU_HZ as f64;
    let end = (seconds * hz) as u64;
    // Console seconds between host-time lines (`ACCUCAST_REPORT_EVERY`, default 5).
    let every = std::env::var("ACCUCAST_REPORT_EVERY").ok().and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0).unwrap_or(5.0);
    let mut next = every;
    let mut last = perf::Counters::now(m, t0);
    // When a real-time run last gave the window its counters.
    let mut published = t0;
    let mut told_lost = false;
    let realtime = live.is_some();
    // A slice of `n` steps is one of about 4 cycles each, also when the CPU sleeps.
    let mut run = |m: &mut Machine<System>, n: u64| {
        let until = m.cycles.saturating_add(4 * n);
        // (A slice in real time runs whole, past the end of the run if it is there.)
        m.nap_until = Some(if realtime { until } else { until.min(end) });
        run_program(m, program, n, &mut observe)
    };
    Ok(loop {
        let stop = match live {
            Some(l) => match l.slice(m, &mut run)? {
                Some(stop) => stop,
                None => break Stop::Limit,
            },
            // Near a save, short slices, so that it lands close to its time.
            None => {
                let n = saves.first().map_or(5_000_000, |s| (s.0.saturating_sub(m.cycles) / 4).clamp(1_000, 5_000_000));
                run(m, n)?
            }
        };
        while saves.first().is_some_and(|s| m.cycles >= s.0) {
            let (_, p) = saves.remove(0);
            write_state(m, &p)?;
        }
        flush_input(m)?;
        if let Some(q) = speaker {
            let cycles = m.cycles;
            let samples = m.mem().dc.aica.take_audio(cycles);
            if let Some(kept) = sound {
                kept.lock().unwrap().extend_from_slice(&samples);
            }
            q.lock().unwrap().extend(samples);
        }
        if let Some(l) = &live
            && published.elapsed() >= perf::EVERY
        {
            published = std::time::Instant::now();
            perf::publish(perf::Counters { host_speed: l.status.host_speed(), ..perf::Counters::now(m, t0) });
            regs::publish(regs::Registers::of(m));
        }
        // The VMUs' screens, for the window's VMU windows: kept when they have changed.
        if live.is_some() {
            vmu::publish_all(m);
        }
        let t = m.cycles as f64 / hz;
        // What the program said (KOS's debug output).
        let done = stop != Stop::Limit || m.cycles >= end || interrupt::asked();
        take_output(m, done);
        if let (Some(l), Some((path, host)), false) = (&live, &m.dcload.lost, told_lost) {
            told_lost = true;
            let folder = host.parent().unwrap_or(host).display();
            l.status.say(live::Said { note: tr!("note.pc_lost").into(), message: Some(tr!("note.pc_lost_long", path = format_args!("/pc{path}"), folder = folder)) });
        }
        if t >= next {
            say!("{t:6.1} s console, {:6.1} s here, {} renders", t0.elapsed().as_secs_f64(), m.mem().renders);
            let now = perf::Counters::now(m, t0);
            now.report(&last);
            last = now;
            while next <= t {
                next += every;
            }
        }
        if done {
            break stop;
        }
    })
}

/// Where the CPU stopped (`stop`, after `secs` of host time), the last jumps and
/// exceptions it took, and what it touched that has no behaviour.
fn report(m: &mut Machine<System>, stop: Stop, secs: f64, jumps: &Jumps) {
    say!("--- stopped: {stop:x?} after {} steps, {} instructions, {} cycles ({:.1} MIPS)", m.steps, m.cpu.insns, m.cycles, m.cpu.insns as f64 / secs / 1e6);
    say!("pc {:08x} pr {:08x} sr {:08x} vbr {:08x} r15 {:08x} sleeping {} ccr {:08x}", m.cpu.pc, m.cpu.pr, m.cpu.sr, m.cpu.vbr, m.cpu.r[15], m.cpu.sleeping, m.bus.ccr());
    say!("r {:08x?}", m.cpu.r);
    jumps.report();
    crate::console::say_unmodelled(m);
}

/// The devices as the run left them: the GD-ROM drive's commands, the DMAs, the sound
/// chip, Holly's external interrupts and the Broadband Adapter.
fn report_devices(m: &mut Machine<System>) {
    let g = &m.mem().dc.gdrom;
    if !g.unknown.is_empty() {
        say!("GD-ROM commands not modelled: {:02x?}", g.unknown);
    }
    for (t, p) in g.history.iter().take(80) {
        say!("  GD packet at {t:>12}: {p:02x?}");
    }
    say!("  GD packets: {}", g.history.len());
    say!("  GD drive: {}", g.describe());
    for (t, e) in g.events.iter().rev().take(12).rev() {
        say!("  GD event at {t:>12}: {e}");
    }
    {
        use accucast_core::sh4::cache::PhysMem;
        let d = &mut m.mem().dc;
        let r: Vec<u32> = [0x005F_7404u32, 0x005F_7408, 0x005F_740C, 0x005F_7414, 0x005F_7418, 0x005F_74F4, 0x005F_74F8].iter().map(|&a| d.read32(a)).collect();
        for (t, star, len, moved) in d.g1_log.iter().rev().take(24).rev() {
            say!("  G1 DMA start at {t:>12}: to {star:08x} len {len:#x} moving {}", if *moved == u32::MAX { "(waits for data)".to_string() } else { format!("{moved:#x}") });
        }
        say!("  G1 DMA: star {:08x} len {:08x} dir {:08x} en {:08x} st {:08x} stard {:08x} lend {:08x}", r[0], r[1], r[2], r[3], r[4], r[5], r[6]);
        say!("  G2 DMA starts: {}", d.g2_log.len());
        for (t, ch, g) in d.g2_log.iter().rev().take(8).rev() {
            say!("  G2 DMA {ch} at {t:>12}: stag {:08x} star {:08x} len {:08x} dir {} tsel {}", g[0], g[1], g[2], g[3], g[4]);
        }
        for (t, ch, g) in &d.g2_refused {
            say!("  G2 DMA {ch} at {t:>12} NOT STARTED (trigger {}): stag {:08x} star {:08x} len {:08x} dir {}", g[4], g[0], g[1], g[2], g[3]);
        }
    }
    {
        // The chip brought to where the CPU stopped, so that the report is of the same
        // moment whatever the thread had been told last.
        let t = m.cycles;
        m.mem().dc.aica.sync(t);
        let report = m.mem().dc.aica.inspect(|c| {
            let mut s = format!("  AICA: at {} ({} samples), sound CPU {}", c.now(), c.samples(), if c.arm_held() { "held in reset" } else { "running" });
            if let Some(a) = &c.arm {
                s += &format!(", pc {:08x} cpsr {:08x} {} clocks\n    r {:08x?}", a.r[15], a.cpsr, a.cycles, &a.r[..15]);
            }
            s += &format!("\n    let out of reset at {:?}", c.arm_starts);
            for (what, (t, n)) in &c.refused {
                s += &format!("\n    NOT MODELLED: {what} ({n} times, first at {t})");
            }
            s
        });
        say!("{report}");
        let d = &m.mem().dc;
        say!(
            "  Holly external interrupts: ISTEXT {:08x}, masks level 2 {:08x} 4 {:08x} 6 {:08x}",
            d.intc.read(0x04),
            d.intc.read(0x14),
            d.intc.read(0x24),
            d.intc.read(0x34)
        );
    }
    if let Some(b) = &m.mem().dc.bba {
        say!("  BBA: link {} frames received {} sent {} dropped {}", if b.link_up() { "up" } else { "down" }, b.received, b.sent, b.dropped);
    }
}

/// The last jumps the CPU took and the first exceptions and interrupts it took, watched
/// step by step (on the reference core: the others do not hand out steps).
struct Jumps {
    /// (step, from, to, times), in a ring: a jump repeating the one before (a loop) counts
    /// there. `at` is how many have been written.
    ring: Vec<(u64, u32, u32, u64)>,
    at: usize,
    /// The PC the step before started at.
    prev: u32,
    /// (step, vector offset from VBR, EXPEVT, INTEVT, SPC), the first 64.
    exceptions: Vec<(u64, u32, u32, u32, u32)>,
}

impl Jumps {
    /// Keeping the last `trace` jumps (at least one).
    fn new(trace: usize) -> Jumps {
        Jumps { ring: vec![(0, 0, 0, 0); trace.max(1)], at: 0, prev: 0, exceptions: Vec::new() }
    }

    /// Before each step: the CPU `c` after `steps` steps.
    fn observe(&mut self, c: &accucast_core::sh4::Cpu, steps: u64) {
        let Jumps { ring, at, prev, exceptions } = self;
        let vec = c.pc.wrapping_sub(c.vbr);
        if c.sr & accucast_core::sh4::sr::BL != 0 && matches!(vec, 0x100 | 0x400 | 0x600) && exceptions.len() < 64 && exceptions.last().map(|e| e.4) != Some(c.spc) {
            exceptions.push((steps, vec, c.expevt, c.intevt, c.spc));
        }
        // Jumps only: (step, from, to), where the PC did not just move on.
        if c.pc != prev.wrapping_add(2) && c.pc != *prev {
            let len = ring.len();
            let last = &mut ring[(*at + len - 1) % len];
            if *at > 0 && (last.1, last.2) == (*prev, c.pc) {
                last.3 += 1;
            } else {
                ring[*at % len] = (steps, *prev, c.pc, 1);
                *at += 1;
            }
        }
        *prev = c.pc;
    }

    /// Say the last jumps and the exceptions taken.
    fn report(&self) {
        let Jumps { ring, at, exceptions, .. } = self;
        let n = ring.len().min(*at);
        say!("last {n} jumps:");
        for i in at - n..*at {
            let (step, from, to, times) = ring[i % ring.len()];
            say!("  step {step:>10} {from:08x} -> {to:08x}{}", if times > 1 { format!(" x{times}") } else { String::new() });
        }
        for (step, vec, expevt, intevt, spc) in exceptions {
            say!("  step {step:>10} vbr+{vec:03x} expevt {expevt:03x} intevt {intevt:03x} spc {spc:08x}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code(Stop::Exit, Some(7)), 7);
        assert_eq!(exit_code(Stop::Exit, Some(-1i32 as u32)), 255);
        assert_eq!((exit_code(Stop::Returned, None), exit_code(Stop::Limit, None)), (0, 0));
        assert_eq!(exit_code(Stop::Asleep, None), 1);
    }
}
