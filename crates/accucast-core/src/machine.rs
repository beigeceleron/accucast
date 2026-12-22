//! A whole machine to run programs on: the SH-4 core behind its caches and
//! on-chip registers, physical memory `M` behind those, and stand-ins for
//! dcload-ip ([`crate::dcload`]) and the boot ROM's system calls ([`crate::bios`]).
//!
//! [`Machine::boot_rom`] runs the boot ROM from reset until it first calls its GD-ROM
//! syscall; [`Machine::start_dcload`] then puts the machine in the state a program finds
//! when `dc-tool -x` starts it: the ELF loaded, dcload's magic and syscall vector in
//! place, `CCR` and the CPU as dcload-ip's `go` leaves them, the ROM's syscalls in RAM.
//! [`Machine::boot_dcload`] does the same with no ROM run, its syscalls served in Rust. [`Machine::run`]
//! then steps until the program exits, returns to dcload, takes an exception
//! dcload would catch, sleeps with nothing to wake it, or runs out of steps.
//!
//! Each step: serve a dcload or ROM syscall if the PC is at its entry; copy the
//! exception registers to the on-chip block; take an interrupt if the IRL lines
//! or an on-chip source has one above IMASK; execute one instruction (with its
//! delay slot); copy back any exception register the program wrote.
//!
//! [`Machine::run`] does without the syscall and interrupt checks while it can: when the
//! CPU would take no interrupt now, it steps the CPU alone until a device's next event,
//! a write to anything but RAM or VRAM ([`PhysMem::io_writes`]), a change of SR.IMASK or
//! SR.BL, the PC reaching the first 64 KB of RAM (dcload and the ROM stubs), or `SLEEP`.
//! Which interrupt the CPU takes depends on nothing else, so the result is the same,
//! step for step, as calling [`Machine::step`].
//!
//! Time is [`Machine::cycles`], and each instruction counts as one CPU cycle.
//! That is a placeholder until the core has a timing model: real code
//! dual-issues and stalls. It drives the timers and the performance counters.
//! A CPU in `SLEEP` skips ahead to the next timer interrupt.

use crate::bios::{self, Bios};
use crate::dcload::{self, Dcload, Outcome};
use crate::elf::Elf;
use crate::sh4::cache::{CacheBus, PhysMem};
use crate::sh4::onchip::OnChip;
use crate::sh4::timing::Pipeline;
use crate::sh4::{Cpu, decode_cached};

// Machine::step looks for these only in the first 64 KB of system RAM.
const fn low(a: u32) -> bool {
    a & 0x1FFF_0000 == 0x0C00_0000
}
const _: () = assert!(low(dcload::ENTRY) && low(dcload::RESTART) && low(dcload::EXC_VBR + 0x600));
const _: () = assert!(low(bios::STUBS) && low(bios::STUBS + 0x100));

/// Why [`Machine::run`] stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The program called `DCLOAD_EXIT` (its code: [`Dcload::exit_code`]).
    Exit,
    /// The program returned to dcload's restart address.
    Returned,
    /// An exception or interrupt went to dcload's handlers (the program had not
    /// installed its own VBR): dcload-ip would print its exception screen.
    DcloadException { vector: u32, expevt: u32, intevt: u32, spc: u32 },
    /// The program asked the ROM for a reset or a menu (R4 the request).
    System(u32),
    /// The CPU is in `SLEEP` and no interrupt can wake it (none will come, or SR.IMASK is
    /// 15).
    Asleep,
    /// A general exception while `SR.BL` was set reset the CPU (`cause` its
    /// EXPEVT, `pc` the step it happened in): the console would reboot
    /// into its boot ROM and dcload would be gone.
    ManualReset { cause: u32, pc: u32 },
    /// The boot ROM called its GD-ROM syscall (a vector at [`GDROM_VECTORS`]) for the
    /// first time: it is about to look for a disc.
    GdromCall,
    /// A bus access never ended (what), and the console locked up: nothing but a reset
    /// gets it back.
    LockedUp(&'static str),
    /// The exception a debugger asked to be stopped at ([`Cpu::watch_exc`]) was raised:
    /// its EXPEVT code, the address saved for it and its TEA. The CPU has entered the
    /// handler and run nothing of it ([`Machine::before_exception`] puts it back).
    Exception { code: u32, pc: u32, tea: u32 },
    /// The watchdog timer overflowed in watchdog mode: the console resets here (a manual
    /// reset if `manual`, else a power-on reset). The reset itself is not carried out.
    WatchdogReset { manual: bool },
    /// The step budget ran out.
    Limit,
}

/// Where the boot ROM leaves the addresses of its GD-ROM syscall: the one programs call
/// (`0x8C00_00BC`, with "misc" behind it) and the second, which the ROM itself calls.
pub const GDROM_VECTORS: [u32; 2] = [bios::VECTORS[3], bios::VECTORS[4]];

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Machine<M: PhysMem> {
    pub cpu: Cpu,
    /// When each instruction issues: the machine's clock.
    pub pipe: Pipeline,
    pub bus: CacheBus<OnChip<M>>,
    pub dcload: Dcload,
    pub bios: Bios,
    /// Steps executed (a branch and its delay slot are one step).
    pub steps: u64,
    /// CPU cycles elapsed ([`Pipeline::now`]).
    pub cycles: u64,
    /// Cycles skipped while the CPU slept.
    pub slept: u64,
    /// For a recording: for each interrupt taken, the clock ([`Machine::cycles`]) at the
    /// first boundary the CPU found it pending and unmasked. A translator that knows when
    /// sources assert takes it at the first boundary at or after that time where it can
    /// (not inside a pair, not with SR.BL set). With it, the address it interrupted.
    pub irq_log: Option<Vec<(u64, u32)>>,
    irq_since: Option<u64>,
    /// Serve dcload's calls in Rust ([`Machine::start_dcload`]).
    pub hle_dcload: bool,
    /// Serve the boot ROM's calls in Rust ([`Machine::boot_dcload`]). Off when the ROM
    /// has run: its own code then lives where the stand-ins hook.
    pub hle_bios: bool,
    /// Stop with [`Stop::GdromCall`] when the CPU reaches one of the ROM's GD-ROM syscalls
    /// ([`Machine::boot_rom`]). In a save state, so one from before a program was started
    /// still says it is to be.
    pub stop_at_gdrom: bool,
    /// Asleep at or after this cycle, [`Machine::run`] returns ([`Stop::Limit`]) with steps
    /// left. A step of a sleeping CPU can take as long as a device takes to wake it, so a
    /// number of steps says little about the time they take; awake, they are not cut short.
    #[serde(skip)]
    pub nap_until: Option<u64>,
    /// The fast core ([`crate::sh4::fast`]), if [`Machine::run`] is to use it for the runs
    /// between interrupt checks; the interpreter otherwise.
    #[serde(skip)]
    pub fast: Option<Box<crate::sh4::fast::FastCore>>,
    /// With the fast core, for measuring the emulator: quiet runs made and the steps
    /// [`Machine::step`] made between them.
    #[serde(skip)]
    pub quiet_runs: u64,
    #[serde(skip)]
    pub single_steps: u64,
}

/// The interrupt priority an IRL INTEVT code stands for: IRL 0-14 encode
/// levels 15-1, at INTEVT `0x200 + 0x20 * IRL`.
fn irl_priority(code: u32) -> u32 {
    15 - (code.wrapping_sub(0x200) / 0x20).min(15)
}

impl<M: PhysMem> Machine<M> {
    pub fn new(mem: M) -> Self {
        Self { cpu: Cpu::new(), pipe: Pipeline::new(), bus: CacheBus::new(OnChip::new(mem)), dcload: Dcload::new(), bios: Bios::new(), steps: 0, cycles: 0, slept: 0, irq_log: None, irq_since: None, hle_dcload: false, hle_bios: false, stop_at_gdrom: false, nap_until: None, fast: None, quiet_runs: 0, single_steps: 0 }
    }

    /// The physical memory behind the caches and on-chip registers.
    pub fn mem(&mut self) -> &mut M {
        &mut self.bus.mem.mem
    }

    /// Load `elf` and enter it the way dcload-ip does, with the ROM's syscall vectors
    /// served in Rust ([`crate::bios`]) and no ROM code run.
    pub fn boot_dcload(&mut self, elf: &Elf) {
        self.hle_bios = true;
        Bios::install(&mut self.bus.mem);
        // What the ROM leaves in Holly's registers that a program can see.
        let (ds, tr) = crate::memmap::G2_TIMEOUTS_AT_BOOT;
        self.bus.mem.write32(crate::memmap::SB_G2DSTO, ds);
        self.bus.mem.write32(crate::memmap::SB_G2TRTO, tr);
        self.start_dcload(elf);
    }

    /// Power on: run the boot ROM (already in memory) from the reset vector until it first
    /// calls its GD-ROM syscall, with its syscall vectors and work area set up. Returns
    /// [`Stop::GdromCall`] there, or what stopped it first.
    pub fn boot_rom(&mut self, max_steps: u64) -> Stop {
        self.stop_at_gdrom = true;
        let stop = self.run(max_steps);
        self.stop_at_gdrom = false;
        stop
    }

    /// Load `elf` and enter it the way dcload-ip does, from whatever ran before (the boot
    /// ROM after [`Machine::boot_rom`]; a stand-in for the ROM after [`Machine::boot_dcload`]):
    /// dirty cache lines written back, dcload's magic and syscall vector in place, `CCR`, the
    /// DMA controllers and the CPU as dcload-ip leaves them. Until a GD-ROM drive and disc
    /// let the ROM boot dcload-ip itself, this stands in for the ROM loading the disc and
    /// dcload starting.
    pub fn start_dcload(&mut self, elf: &Elf) {
        self.hle_dcload = true;
        self.dcload.exit_code = None;
        self.bus.write_back_all();
        Dcload::install(self.dcload.kind, &mut self.bus.mem);
        elf.load(&mut self.bus.mem);
        // The DMAC and CH2-DMA as the boot ROM and dcload-ip leave them (dma_suite).
        self.bus.mem.dmac = crate::sh4::dmac::Dmac::at_boot();
        self.bus.mem.mem.write32(crate::memmap::SB_C2DSTAT, 0x1000_0000);
        // Under dcload-serial (with or without a dc-tool) the serial port is the loader's, set up.
        if self.dcload.kind != dcload::Kind::Ip {
            self.bus.mem.scif.dcload_serial(self.cycles);
        }
        self.bus.set_ccr(dcload::CCR);
        dcload::go_state(&mut self.cpu, elf.entry);
    }

    /// Whether [`Machine::step`] has anything to look for in the first 64 KB of RAM.
    fn watch_low(&self) -> bool {
        self.hle_dcload || self.hle_bios || self.stop_at_gdrom
    }

    /// Execute one step, or say why the machine cannot go on.
    pub fn step(&mut self) -> Option<Stop> {
        let pc = self.cpu.pc;
        // dcload's entry and restart points, the ROM stubs and dcload's exception
        // vectors all lie in the first 64 KB of system RAM: one test skips them all.
        if self.watch_low() && low(pc) {
            if self.stop_at_gdrom {
                for a in GDROM_VECTORS {
                    let v = self.bus.peek32(a);
                    if v != 0 && pc & 0x1FFF_FFFF == v & 0x1FFF_FFFF {
                        return Some(Stop::GdromCall);
                    }
                }
            }
            if self.hle_dcload && Dcload::at_entry(pc) {
                self.steps += 1;
                self.dcload.now = self.cycles;
                return match self.dcload.call(&mut self.cpu, &mut self.bus) {
                    Outcome::Exit => Some(Stop::Exit),
                    Outcome::Continue => None,
                };
            }
            if self.hle_bios && let Some(v) = Bios::at_entry(pc) {
                self.steps += 1;
                return match self.bios.call(v, &mut self.cpu, &mut self.bus) {
                    bios::Outcome::System(r) => Some(Stop::System(r)),
                    bios::Outcome::Continue => None,
                };
            }
            if self.hle_dcload && pc & 0x1FFF_FFFF == dcload::RESTART & 0x1FFF_FFFF {
                return Some(Stop::Returned);
            }
            if self.hle_dcload && self.cpu.vbr == dcload::EXC_VBR {
                let vector = pc.wrapping_sub(dcload::EXC_VBR);
                if matches!(vector, 0x100 | 0x400 | 0x600) {
                    let c = &self.cpu;
                    return Some(Stop::DcloadException { vector, expevt: c.expevt, intevt: c.intevt, spc: c.spc });
                }
            }
        }
        let c = &self.cpu;
        self.bus.mem.cpu_regs = crate::sh4::onchip::CpuRegs { tea: c.tea, tra: c.tra, expevt: c.expevt, intevt: c.intevt };
        self.bus.mem.set_now(self.cycles);
        let irl = self.bus.mem.irl(self.cpu.imask()).map(|code| (irl_priority(code), code));
        let mut took = false;
        let polled = self.bus.mem.intc.poll(self.cpu.imask(), irl);
        if polled.is_none() {
            self.irq_since = None;
        }
        if let Some((_, code)) = polled {
            let since = *self.irq_since.get_or_insert(self.cycles);
            // Not between the two instructions of an issue cycle, nor between a branch
            // and its slot: the one after is where it lands.
            let next = (!self.cpu.sleeping).then(|| {
                let w = self.bus.peek_fetch(self.cpu.pc);
                (w, decode_cached(w))
            });
            let between = next.is_some_and(|(w, op)| self.pipe.mid_pair(&self.cpu, w, op));
            if !between {
                took = self.cpu.enter_interrupt(code);
                if took {
                    self.pipe.interrupt(&self.cpu, next);
                    self.cycles = self.pipe.now();
                    self.irq_since = None;
                    if let Some(l) = &mut self.irq_log {
                        l.push((since, self.cpu.spc));
                    }
                }
            }
        }
        if !took && self.cpu.sleeping {
            // With SR.IMASK at 15 no interrupt can wake the CPU (each needs a priority
            // above IMASK, and 15 is the highest): the console hangs here for good.
            if self.cpu.imask() == 15 {
                return Some(Stop::Asleep);
            }
            // Nothing to do until a device raises something.
            return match self.bus.mem.next_event() {
                Some(t) if t > self.cycles => {
                    self.slept += t - self.cycles;
                    self.pipe.skip(t - self.cycles);
                    self.cycles = self.pipe.now();
                    None
                }
                _ => Some(Stop::Asleep),
            };
        }
        if !took {
            let resets = self.cpu.manual_resets;
            self.cpu.step_timed(&mut self.bus, &mut self.pipe);
            self.cycles = self.pipe.now();
            if self.cpu.manual_resets != resets {
                self.steps += 1;
                return Some(Stop::ManualReset { cause: self.cpu.reset_cause, pc });
            }
            if let Some(what) = self.bus.mem.locked_up() {
                return Some(Stop::LockedUp(what));
            }
        }
        if let Some(r) = self.bus.mem.take_cpu_writes() {
            (self.cpu.tea, self.cpu.tra, self.cpu.expevt, self.cpu.intevt) = (r.tea, r.tra, r.expevt, r.intevt);
        }
        self.steps += 1;
        None
    }

    /// Step until something stops the machine, at most `max_steps` times. With
    /// [`Machine::fast`] the quiet runs between steps go to the fast core.
    pub fn run(&mut self, max_steps: u64) -> Stop {
        if self.fast.is_none() {
            return self.run_with(max_steps, |_, _| {});
        }
        // A quiet run first, again after each that ends (a device's event, SR's gate, a
        // write outside memory) while the CPU still has nothing to take; `step` only where
        // one cannot run (an interrupt to take, SLEEP, the first 64 KB of RAM). A quiet
        // run's step is the step `step` would make there.
        let mut left = max_steps;
        loop {
            if left == 0 || self.napped() {
                break Stop::Limit;
            }
            let (n, stop) = self.run_quiet_fast(left);
            if let Some(s) = stop.or_else(|| self.watched()) {
                break s;
            }
            if n > 0 {
                self.quiet_runs += 1;
                left -= n;
                continue;
            }
            self.single_steps += 1;
            if let Some(s) = self.step().or_else(|| self.watched()) {
                break s;
            }
            left -= 1;
        }
    }

    fn napped(&self) -> bool {
        self.cpu.sleeping && self.nap_until.is_some_and(|t| self.cycles >= t)
    }

    /// The stop for an exception a debugger watches for, if the last step raised it.
    fn watched(&mut self) -> Option<Stop> {
        if let Some(manual) = self.bus.mem.wdt.reset.take() {
            return Some(Stop::WatchdogReset { manual });
        }
        let (pc, tea) = self.cpu.watch_hit.take()?;
        Some(Stop::Exception { code: self.cpu.expevt, pc, tea })
    }

    /// After [`Stop::Exception`]: the CPU as it was before the instruction that raised
    /// it (PC, SR and R15 from SPC, SSR and SGR; the instruction has changed nothing
    /// else), for a debugger to look at and step through. The pipeline's timing is not
    /// put back: time from here on is not the console's.
    pub fn before_exception(&mut self) {
        let c = &mut self.cpu;
        c.pc = c.spc;
        c.set_sr(c.ssr);
        c.r[15] = c.sgr;
    }

    /// What ends a quiet run from here, or `None` if the CPU would take an interrupt now
    /// (or sleeps).
    fn quiet_limits(&mut self, max: u64) -> Option<crate::sh4::fast::Quiet> {
        if self.cpu.sleeping {
            return None;
        }
        // As `step` polls: the devices brought up to the clock first.
        self.bus.mem.set_now(self.cycles);
        let imask = self.cpu.imask();
        let irl = self.bus.mem.irl(imask).map(|code| (irl_priority(code), code));
        if self.bus.mem.intc.poll(imask, irl).is_some() {
            return None;
        }
        // Nothing to take: as `step` finds it.
        self.irq_since = None;
        let c = &self.cpu;
        self.bus.mem.cpu_regs = crate::sh4::onchip::CpuRegs { tea: c.tea, tra: c.tra, expevt: c.expevt, intevt: c.intevt };
        Some(crate::sh4::fast::Quiet {
            max,
            until: self.bus.mem.next_event().unwrap_or(u64::MAX),
            gate: self.cpu.sr & crate::sh4::fast::GATE,
            io: self.bus.mem.io_writes(),
            watch_low: self.watch_low(),
            resume: true,
        })
    }

    /// [`Machine::run_quiet`] on the fast core.
    fn run_quiet_fast(&mut self, max: u64) -> (u64, Option<Stop>) {
        let Some(q) = self.quiet_limits(max) else { return (0, None) };
        let fast = self.fast.as_mut().expect("the fast core");
        let end = fast.quiet(&mut self.cpu, &mut self.bus, &mut self.pipe, &q);
        self.cycles = self.pipe.now();
        self.steps += end.steps;
        if let Some(pc) = end.reset {
            return (end.steps, Some(Stop::ManualReset { cause: self.cpu.reset_cause, pc }));
        }
        if let Some(what) = self.bus.mem.locked_up() {
            return (end.steps, Some(Stop::LockedUp(what)));
        }
        if self.bus.mem.io_writes() != q.io
            && let Some(r) = self.bus.mem.take_cpu_writes()
        {
            (self.cpu.tea, self.cpu.tra, self.cpu.expevt, self.cpu.intevt) = (r.tea, r.tra, r.expevt, r.intevt);
        }
        (end.steps, None)
    }

    /// [`Machine::run`], calling `observe(cpu, steps)` before every step: the CPU as the
    /// step finds it, and the steps taken so far.
    pub fn run_with(&mut self, max_steps: u64, mut observe: impl FnMut(&Cpu, u64)) -> Stop {
        let mut left = max_steps;
        let stop = loop {
            if left == 0 || self.napped() {
                break Stop::Limit;
            }
            observe(&self.cpu, self.steps);
            if let Some(s) = self.step().or_else(|| self.watched()) {
                break s;
            }
            left -= 1;
            let (n, stop) = self.run_quiet(left, &mut observe);
            if let Some(s) = stop {
                break s;
            }
            left -= n;
        };
        stop
    }

    /// [`Machine::step`] without the syscall and interrupt checks, at most `max` times,
    /// for as long as they could find nothing (see the module notes). Returns the steps
    /// taken and a manual reset if one stopped it.
    fn run_quiet(&mut self, max: u64, observe: &mut impl FnMut(&Cpu, u64)) -> (u64, Option<Stop>) {
        if self.cpu.sleeping {
            return (0, None);
        }
        // Nothing the CPU would take now (a source may be pending under IMASK)...
        let imask = self.cpu.imask();
        let irl = self.bus.mem.irl(imask).map(|code| (irl_priority(code), code));
        if self.bus.mem.intc.poll(imask, irl).is_some() {
            return (0, None);
        }
        // ...nor later, while IMASK and BL stay, no device reaches its next event and the
        // program writes only to memory.
        let gate = self.cpu.sr & (crate::sh4::sr::BL | 0xF << crate::sh4::sr::IMASK_SHIFT);
        let until = self.bus.mem.next_event().unwrap_or(u64::MAX);
        let io = self.bus.mem.io_writes();
        // The exception registers go to the on-chip block once: in here the CPU changes
        // them only by taking an exception, which sets SR.BL (or resets) and so ends the
        // loop, and the program only by a P4 write, which ends it too.
        let c = &self.cpu;
        self.bus.mem.cpu_regs = crate::sh4::onchip::CpuRegs { tea: c.tea, tra: c.tra, expevt: c.expevt, intevt: c.intevt };
        let watch = self.watch_low();
        let mut n = 0;
        while n < max && self.cycles < until && !(watch && low(self.cpu.pc)) && !self.cpu.sleeping {
            observe(&self.cpu, self.steps);
            let pc = self.cpu.pc;
            self.bus.mem.set_now(self.cycles);
            let resets = self.cpu.manual_resets;
            self.cpu.step_timed(&mut self.bus, &mut self.pipe);
            self.cycles = self.pipe.now();
            n += 1;
            self.steps += 1;
            if self.cpu.manual_resets != resets {
                return (n, Some(Stop::ManualReset { cause: self.cpu.reset_cause, pc }));
            }
            if self.bus.mem.io_writes() != io {
                if let Some(r) = self.bus.mem.take_cpu_writes() {
                    (self.cpu.tea, self.cpu.tra, self.cpu.expevt, self.cpu.intevt) = (r.tea, r.tra, r.expevt, r.intevt);
                }
                if let Some(what) = self.bus.mem.locked_up() {
                    return (n, Some(Stop::LockedUp(what)));
                }
                break;
            }
            if self.cpu.sr & (crate::sh4::sr::BL | 0xF << crate::sh4::sr::IMASK_SHIFT) != gate {
                break;
            }
        }
        (n, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memmap::Dreamcast;

    /// Assemble a program at `0x8C01_0000` from 16-bit opcodes and a literal pool.
    fn program(code: &[u16], pool: &[u32]) -> Elf {
        let mut data: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        while data.len() % 4 != 0 {
            data.push(0);
        }
        data.extend(pool.iter().flat_map(|w| w.to_le_bytes()));
        Elf {
            entry: 0x8C01_0000,
            segments: vec![crate::elf::Segment { vaddr: 0x8C01_0000, memsz: data.len() as u32, data }],
            symbols: vec![],
        }
    }

    #[test]
    fn hello_through_the_dcload_syscall() {
        // r4 = WRITE, r5 = 1, r6 = &msg, r7 = 6; jsr @vector; then EXIT.
        // Literal pool at 0x8C01_0020: vector address, message address.
        let code = [
            0xD007, // mov.l @(0x1C,pc),r0  -> pool[0] (pc+4 = 0x8C010004, +0x1C = 0x20)
            0x6002, // mov.l @r0,r0      (the syscall entry)
            0xE401, // mov #1,r4
            0xE501, // mov #1,r5
            0xD606, // mov.l @(0x18,pc),r6 -> pool[1] (pc+4 = 0x8C01000C &~3, +0x18 = 0x24)
            0xE706, // mov #6,r7
            0x400B, // jsr @r0
            0x0009, // nop
            0xD003, // mov.l @(0x0C,pc),r0 -> pool[0] (pc+4 = 0x8C010014, +0x0C = 0x20)
            0x6002, // mov.l @r0,r0
            0xE40F, // mov #15,r4
            0x400B, // jsr @r0
            0x0009, // nop
            0x0009, 0x0009, 0x0009,
        ];
        let elf = program(&code, &[dcload::VECTOR_ADDR, 0x8C01_0028, u32::from_le_bytes(*b"hell"), u32::from_le_bytes(*b"o\n\0\0")]);
        let mut m = Machine::new(Dreamcast::new());
        m.boot_dcload(&elf);
        assert_eq!(m.cpu.pc, 0xAC01_0000);
        assert_eq!(m.run(100), Stop::Exit);
        assert_eq!(m.dcload.console, b"hello\n");
        assert_eq!(m.dcload.calls, [(1, 6), (15, 0)]);
    }

    #[test]
    fn tmu0_wakes_a_sleeping_cpu() {
        // TCOR0 = TCNT0 = 9, TCR0 = UNIE, IPRA = 0xF000 (TMU0 priority 15),
        // TSTR = 1, SR = MD with IMASK 0, SLEEP.
        let lit = |i: u16, n: u16, k: u16| 0xD000 | n << 8 | (32 + 4 * k - ((2 * i) & !3) - 4) / 4;
        let code = [
            lit(0, 1, 0),
            0xE009, // mov #9,r0
            0x1102, // mov.l r0,@(8,r1)   TCOR0
            0x1103, // mov.l r0,@(12,r1)  TCNT0
            0xE020, // mov #0x20,r0
            0x8118, // mov.w r0,@(16,r1)  TCR0
            lit(6, 2, 1),
            lit(7, 0, 2),
            0x2201, // mov.w r0,@r2       IPRA
            0xE001, // mov #1,r0
            0x8014, // mov.b r0,@(4,r1)   TSTR
            lit(11, 0, 3),
            0x400E, // ldc r0,sr
            0x001B, // sleep
            0x0009,
            0x0009,
        ];
        let elf = program(&code, &[0xFFD8_0000, 0xFFD0_0004, 0xF000, 0x4000_0000]);
        let mut m = Machine::new(Dreamcast::new());
        m.boot_dcload(&elf);
        let stop = m.run(100);
        assert!(matches!(stop, Stop::DcloadException { vector: 0x600, intevt: 0x400, .. }), "{stop:x?}");
        assert!(m.slept > 0);
        // 10 counts of Pφ/4 = 160 CPU cycles after TSTR was written, which is itself
        // some 200 cycles in: the code's cache misses and five writes on the peripheral bus.
        assert!((160..400).contains(&m.cycles), "{}", m.cycles);
        // Told to come back once asleep it does, and goes on to the same end.
        let mut n = Machine::new(Dreamcast::new());
        n.boot_dcload(&elf);
        n.nap_until = Some(0);
        assert_eq!(n.run(100), Stop::Limit);
        assert!(n.cpu.sleeping && n.steps < 20);
        n.nap_until = None;
        assert_eq!((n.run(100), n.cycles, n.steps), (stop, m.cycles, m.steps));
    }

    #[test]
    fn returning_and_faulting_stop_the_machine() {
        let mut m = Machine::new(Dreamcast::new());
        m.boot_dcload(&program(&[0x000B, 0x0009], &[]));
        assert_eq!(m.run(10), Stop::Returned);

        // dcload starts a program with SR.BL set (go.s: SR = 0x500000F0), so a
        // TRAPA before the program unblocks is a manual reset, not a trap.
        let mut m = Machine::new(Dreamcast::new());
        m.boot_dcload(&program(&[0xC305], &[])); // trapa #5
        assert!(matches!(m.run(10), Stop::ManualReset { cause: 0x160, .. }));

        // Once BL is clear it reaches dcload's handler.
        let mut m = Machine::new(Dreamcast::new());
        // stc sr,r0; mov #0x10,r1; shll16 r1; shll8 r1; not r1,r1; and r1,r0; ldc r0,sr; trapa #5
        m.boot_dcload(&program(&[0x0002, 0xE110, 0x4128, 0x4118, 0x6117, 0x2019, 0x400E, 0xC305], &[]));
        assert_eq!(m.run(20), Stop::DcloadException { vector: 0x100, expevt: 0x160, intevt: 0, spc: 0xAC01_0010 });
    }
}
