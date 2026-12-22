//! The fast core: blocks decoded from what the
//! instruction cache holds, run with a cycle schedule worked out once per block and
//! pipeline state, beside the reference interpreter ([`Cpu::step_timed`] with
//! [`Pipeline`]) that it hands anything else to.
//!
//! **One machine state.** The fast core works on the same [`Cpu`], [`CacheBus`] and
//! [`Pipeline`] as the interpreter. Instructions run through the interpreter's own
//! `exec`, on the real bus; what the fast core replaces is the per-instruction work
//! around them: the fetch through the instruction cache, the decode, and the pipeline
//! model. Its timer ([`FastTimer`]) gives the bus the cycle each instruction issued in
//! from the block's schedule, so the bus model, the caches and the devices see the same
//! accesses at the same cycles as under the interpreter.
//!
//! **Schedules.** A block is entered in a pipeline state ([`Carry`]: what the instructions
//! before it leave for those after). The reference [`Pipeline`] times the block from that
//! state once ([`Pipeline::issue_static`]): each instruction's issue cycle from entry, and
//! for each way out (falling through, the branch taken) the cycles to the exit, the state
//! it leaves and the performance-counter events counted. Bus holds are added at run time
//! as the bus makes them. The fast core keeps the pipeline as (state, last issue cycle,
//! holds) and writes it back into the [`Pipeline`] (`set_carry_at`) whenever the
//! interpreter takes over, so either can run any step.
//!
//! **When a block runs from its schedule.** Privileged mode, every line of its code in
//! the instruction cache with the words it was decoded from, the line a taken branch's
//! fetch runs on into there too, and (entered at a branch's target) no instruction-cache
//! fill still going in. Otherwise the step goes to the interpreter. Inside a block,
//! dynamic cases are handled as the interpreter would: an exception (the pipeline is
//! rebuilt to just before the instruction and the interpreter's timing finishes it), an
//! access to the performance counters (answered from the schedule so far), an access to
//! the CPU's own registers (the pipeline does not count it as an operand access: the
//! block is timed again without it), the clock reaching the next device event or the
//! step limit at a step boundary (the run stops there).
//!
//! What ends a run ([`Quiet`]) is what ends `Machine`'s quiet run of the interpreter, so
//! the two agree step for step: the step budget, the clock reaching the next event, a
//! write outside RAM and video memory, SR.BL or SR.IMASK changing, the CPU asleep, and
//! (with the dcload or ROM stand-ins) the PC in the first 64 KB of RAM. Interrupts are
//! taken by the caller between runs, at the first boundary the clock has reached their
//! time ([`crate::machine::Machine::step`]).

use super::cache::{CacheBus, LINE, PhysMem};
use super::decode::{FOp, Op, Sys, decode_cached};
use super::timing::{AHEAD_TURN, CARRY_BASE, Carry, FETCH_QUEUE, FetchState, mode, PMCR1, PMCR2, PMCTR1H, PMCTR2L, Pipeline, Timed, Timer};
use super::{Bus, Cpu, expevt, fpscr, sr};
use std::collections::HashMap;

#[cfg(jit)]
mod jit;

/// What ends a quiet run: run at most `max` steps, while the clock is before `until`, SR's
/// BL and IMASK bits are `gate`, the count of writes outside memory is `io`, and (with
/// `watch_low`) the PC is not in the first 64 KB of system RAM.
///
/// With `resume`, `until` is the devices' next event, and at the step boundary the clock
/// reaches it the run does what `Machine::step` would there: brings the devices up to
/// date, and if that leaves the CPU nothing to take runs on to the next event. (Without
/// it, `until` is the caller's: an interrupt source of its own.)
#[derive(Clone, Copy, Debug)]
pub struct Quiet {
    pub max: u64,
    pub until: u64,
    pub gate: u32,
    pub io: u64,
    pub watch_low: bool,
    pub resume: bool,
}

/// At the step boundary at `now` after a step that wrote outside memory: what the machine
/// does there ([`Quiet::resume`]): the exception registers the program may have written in
/// the on-chip block brought over, the devices up to date, a look for an interrupt.
/// Whether the run goes on, `q.until` and `q.io` then as a new run would have them.
fn resume_io<P: PhysMem>(cpu: &mut Cpu, bus: &mut CacheBus<P>, q: &mut Quiet, now: u64) -> bool {
    if !q.resume {
        return false;
    }
    let mut r = [cpu.tea, cpu.tra, cpu.expevt, cpu.intevt];
    bus.mem.exchange_cpu_regs(&mut r);
    [cpu.tea, cpu.tra, cpu.expevt, cpu.intevt] = r;
    bus.mem.advance(now);
    if bus.mem.pending(cpu.imask()) {
        return false;
    }
    q.until = bus.mem.next_event().unwrap_or(u64::MAX);
    q.io = bus.mem.io_writes();
    now < q.until
}

/// At a step boundary at `now`, the clock at or past `q.until`: whether the run goes on
/// ([`Quiet::resume`]), `q.until` then the next event.
fn resume<P: PhysMem>(cpu: &Cpu, bus: &mut CacheBus<P>, q: &mut Quiet, now: u64) -> bool {
    if !q.resume {
        return false;
    }
    bus.mem.advance(now);
    if bus.mem.pending(cpu.imask()) {
        return false;
    }
    q.until = bus.mem.next_event().unwrap_or(u64::MAX);
    now < q.until
}

/// What [`FastCore::quiet_each`] hands the machine's state to: the CPU, the bus, the
/// pipeline (written back), and the steps taken so far.
pub type Each<'a, P> = dyn FnMut(&mut Cpu, &mut CacheBus<P>, &mut Pipeline, u64) + 'a;

/// SR's bits a quiet run stops on.
pub const GATE: u32 = sr::BL | 0xF << sr::IMASK_SHIFT;

/// What of the operand cache's mode generated code is made for: its hit path compares
/// and finds lines by these, and all of it is given up when one changes
/// ([`FastCore::drop_code`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hits {
    /// An address in the first 512 MB of P0 hits as one in P1 does: nothing is translated
    /// (`MMUCR.AT` clear) and a store there is copied back as P1's are (`CCR.WT` clear;
    /// P1's own `CCR.CB` is asked of every run: `jit::hit_mode`). Else P1 alone.
    pub p0: bool,
    /// `CCR.OIX`: a line's number has address bit 25 where it otherwise has bit 13.
    pub oix: bool,
}

impl Hits {
    /// As the bus is now.
    #[inline]
    pub fn of<P: PhysMem>(bus: &CacheBus<P>) -> Hits {
        use super::cache::ccr;
        Hits { p0: !bus.mmu_on() && bus.ccr() & ccr::WT == 0, oix: bus.ccr() & ccr::OIX != 0 }
    }

    /// Whether `a` is where the hit path looks: P1, and with [`Hits::p0`] the first
    /// 512 MB of P0.
    #[inline]
    pub fn area(self, a: u32) -> bool {
        a >> 29 == 4 || (self.p0 && a >> 29 == 0)
    }

    /// The operand cache's line for `a`.
    #[inline]
    pub fn line(self, a: u32) -> usize {
        if self.oix { ((a >> 25 & 1) << 8 | (a >> 5 & 0xFF)) as usize } else { (a >> 5 & 0x1FF) as usize }
    }
}

/// The first 64 KB of system RAM (dcload's entry points, the ROM stubs).
pub const fn low(a: u32) -> bool {
    a & 0x1FFF_0000 == 0x0C00_0000
}

/// How a quiet run ended: the steps it took, and the PC of a step that took a manual
/// reset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuietEnd {
    pub steps: u64,
    pub reset: Option<u32>,
}

fn go_on(cpu: &Cpu, now: u64, n: u64, q: &Quiet) -> bool {
    n < q.max && now < q.until && !(q.watch_low && low(cpu.pc)) && !cpu.sleeping
}

/// One step on the interpreter as a quiet run makes it: the devices told the time the
/// step starts at, the step. The PC it started at if it took a manual reset.
fn ref_step<P: PhysMem>(cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline) -> Option<u32> {
    bus.mem.advance(pipe.now());
    let (pc, resets) = (cpu.pc, cpu.manual_resets);
    cpu.step_timed(bus, pipe);
    (cpu.manual_resets != resets).then_some(pc)
}

/// A quiet run on the interpreter alone.
pub fn quiet_ref<P: PhysMem>(cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, q: &Quiet) -> QuietEnd {
    let mut q = *q;
    let q = &mut q;
    let mut n = 0;
    loop {
        if pipe.now() >= q.until && !resume(cpu, bus, q, pipe.now()) {
            break;
        }
        if !go_on(cpu, pipe.now(), n, q) {
            break;
        }
        let r = ref_step(cpu, bus, pipe);
        n += 1;
        if r.is_some() {
            return QuietEnd { steps: n, reset: r };
        }
        if cpu.sr & GATE != q.gate || (bus.mem.io_writes() != q.io && !resume_io(cpu, bus, q, pipe.now())) {
            break;
        }
    }
    QuietEnd { steps: n, reset: None }
}

// ----- blocks ----------------------------------------------------------------------------

/// FPSCR's bits an FPU instruction's timing depends on.
const MODE: u32 = fpscr::PR | fpscr::SZ | fpscr::FR;
/// The FPSCR bits a block is decoded and compiled for: [`MODE`], and the rounding mode
/// and exception enables, which decide whether generated code may do an FPU instruction
/// on the host's FPU (only an LDS or LDC to FPSCR changes them, and it ends its block).
pub(super) const KEY: u32 = MODE | fpscr::RM | fpscr::ENABLES;
/// The most instructions in a block (with room for a branch and its slot in 64 bits).
const MAX_INS: usize = 60;
const CCR: u32 = 0xFF00_001C;
/// The direct-mapped table of blocks last found: by address, so code within 128 KB has a
/// place each (a big game's blocks, tens of thousands, shared 4096 places badly).
const NEAR: usize = 1 << 16;

/// The fetch history: issue cycles, appended, the last eight of them what the pipeline's
/// fetch keeps. Linear, so that generated code writes a block's records at fixed offsets
/// from its pointer (`r13`) and moves it once; the last eight go back to the start when it
/// fills ([`HIST_LIMIT`] for generated code, the end for Rust).
/// How many answers [`FastCore::target_wait`] keeps.
const WAITED: usize = 4096;
const SLOT_DUE: usize = 1024;
const HIST: usize = 1024;
/// Generated code is entered, and chains on, only below this: a block adds at most 64.
const HIST_LIMIT: usize = HIST - 128;

#[repr(C, align(64))]
struct Block {
    // What finding a block and entering it read come first, in one host cache line.
    /// What the instruction cache holds while the block is what a fetch finds
    /// ([`Checks`]), as last worked out. Generated code that chains into the block makes
    /// the same checks.
    checks: Checks,
    /// The block decoded before it at the same address and mode, from other code (each
    /// stays as it is, with its schedules and generated code, for when the cache holds
    /// its code again).
    older: Option<u32>,
    /// The schedules last used ([`Memo`]).
    memo: [Memo; 2],
    /// The line a taken branch's fetch runs on into ([`Pipeline`]'s `ahead`).
    ahead: Option<u32>,
    /// Some of it is in the first 64 KB of RAM.
    low: bool,
    /// It ends with an RTE: its schedule has it made in a handler, SR.BL set
    /// ([`Pipeline`]'s `rte_bl`); entered with BL clear the interpreter runs it. (Such a
    /// block has no code, `jit::branch_compiled`, so nothing chains into it.)
    rte: bool,
    /// Instructions whose last access was to the CPU's own registers, which the pipeline
    /// counts as no operand access: the block is entered with the schedule that has them
    /// so ([`Sched::noacc`]), not timed anew after each.
    p4: u64,
    pc: u32,
    /// FPSCR's [`KEY`] bits when it is entered.
    fpscr: u32,
    words: Vec<u16>,
    ops: Vec<Op>,
    /// Instructions that make an operand access, and those whose first access is counted
    /// (not a cache instruction's).
    acc: u64,
    counted: u64,
    /// The branch's index if the block ends in one; its delay slot after it if it has one.
    br: Option<usize>,
    delayed: bool,
    /// The branch can be taken, or is always taken.
    can_take: bool,
    always: bool,
    /// A BT or BF over one instruction: that instruction's word (fetched and annulled).
    skip: Option<u16>,
    /// The lines the code is in (by address), with what they held when it was decoded.
    lines: Vec<(u32, [u8; LINE])>,
}

/// A schedule a block was last entered with, and what entering the block again in that
/// state needs of it: kept with the block, because the schedule itself is somewhere else
/// in memory (a host cache miss an entry, when entries from the dispatcher are what the
/// instruction cache's misses leave of them).
#[derive(Clone, Copy)]
struct Memo {
    /// The entry state (`u32::MAX`: none) and the schedule.
    carry: u32,
    si: u32,
    /// The schedule's generated code, its first and last issue offsets and how many
    /// instructions it has.
    #[cfg(jit)]
    code: Option<jit::Compiled>,
    first: u32,
    last: u32,
    len: u32,
}

impl Memo {
    const NONE: Memo = Memo {
        carry: u32::MAX,
        si: 0,
        #[cfg(jit)]
        code: None,
        first: 0,
        last: 0,
        len: 0,
    };

    fn of(carry: u32, si: usize, s: &Sched) -> Memo {
        Memo {
            carry,
            si: si as u32,
            #[cfg(jit)]
            code: s.code,
            first: s.first,
            last: s.last,
            len: s.len,
        }
    }
}

/// What the instruction cache must hold for a block to be what a fetch finds: in each of
/// its lines' places the contents it was decoded from (by their number): places in
/// [`CacheBus::ic_ident`] taken as one row of numbers, and the number wanted in each. They
/// stand while [`CacheBus::ic_epoch`] does. Held in the block itself (finding a block reads
/// them). (The line a taken branch's fetch runs on into is looked for when the branch is
/// taken: [`FastCore::ahead_fill`].)
#[derive(Clone, Copy)]
struct Checks {
    n: u8,
    at: [u16; Checks::MOST],
    want: [u32; Checks::MOST],
}

impl Checks {
    /// A block's instructions and a delay slot lie in five lines at most; one more ahead.
    const MOST: usize = 7;
    /// Not worked out (or all lines have changed since).
    const NONE: Checks = Checks { n: u8::MAX, at: [0; Checks::MOST], want: [0; Checks::MOST] };

    fn iter(&self) -> impl Iterator<Item = (usize, u32)> + '_ {
        let n = if self.n == u8::MAX { 0 } else { self.n as usize };
        self.at[..n].iter().zip(&self.want[..n]).map(|(&i, &w)| (i as usize, w))
    }

    /// The checks for `b`, which the cache holds now.
    fn of<P: PhysMem>(bus: &CacheBus<P>, b: &Block) -> Checks {
        let mut c = Checks { n: 0, ..Checks::NONE };
        let ident = bus.ic_ident.as_flattened();
        for i in b.lines.iter().map(|l| 2 * bus.ic_slot(l.0)) {
            (c.at[c.n as usize], c.want[c.n as usize]) = (i as u16, ident[i]);
            c.n += 1;
        }
        c
    }
}

/// Whether the instruction cache holds what `b` depends on, as last worked out.
#[inline]
fn current<P: PhysMem>(bus: &CacheBus<P>, b: &Block) -> bool {
    let ident = bus.ic_ident.as_flattened();
    b.checks.n != u8::MAX && b.checks.iter().all(|(i, w)| ident[i] == w)
}

impl Block {
    /// Instructions run when the branch is not taken (or the block has none).
    fn fall_len(&self) -> usize {
        self.br.map_or(self.ops.len(), |b| b + 1)
    }
}

/// Whether a branch may come within [`EARLY_WINDOW`](super::timing::EARLY_WINDOW) after
/// instruction `i` of `b`: in the block, or in the next (a branch's delay slot is the
/// block's last, its target the next block's first).
fn near_branch(b: &Block, i: usize) -> bool {
    let w = super::timing::EARLY_WINDOW as usize;
    b.br.is_some_and(|br| br > i && br <= i + w) || i + w >= b.fall_len()
}

fn ends_block(op: Op) -> bool {
    matches!(
        op,
        Op::Sleep
            | Op::Trapa { .. }
            | Op::LoadSys { reg: Sys::Sr | Sys::Fpscr, .. }
            | Op::LoadSysInc { reg: Sys::Sr | Sys::Fpscr, .. }
    )
}

/// Whether `op` makes an operand access, and whether the first is counted as one (a cache
/// instruction's is not): what [`Pipeline::issue_static`] is told.
fn accesses(op: Op) -> (bool, bool) {
    use FOp::*;
    match op {
        Op::Pref { .. } | Op::Ocbi { .. } | Op::Ocbp { .. } | Op::Ocbwb { .. } | Op::Movca { .. } | Op::Un { op: super::Un::Tas, .. } => (true, false),
        Op::Load { .. }
        | Op::LoadInc { .. }
        | Op::Store { .. }
        | Op::StoreDec { .. }
        | Op::LoadR0 { .. }
        | Op::StoreR0 { .. }
        | Op::LoadDisp { .. }
        | Op::StoreDisp { .. }
        | Op::LoadGbr { .. }
        | Op::StoreGbr { .. }
        | Op::LoadPc { .. }
        | Op::AluGbr { .. }
        | Op::MacL { .. }
        | Op::MacW { .. }
        | Op::LoadSysInc { .. }
        | Op::StoreSysDec { .. }
        | Op::Fpu { op: FmovLoad | FmovLoadInc | FmovStore | FmovStoreDec | FmovLoadR0 | FmovStoreR0, .. } => (true, true),
        _ => (false, false),
    }
}

/// FPSCR's mode bits after `op`.
fn mode_after(op: Op, f: u32) -> u32 {
    match op {
        Op::Fpu { op: FOp::Fschg, .. } => f ^ fpscr::SZ,
        Op::Fpu { op: FOp::Frchg, .. } => f ^ fpscr::FR,
        _ => f,
    }
}

/// The line a taken branch at `at` has the fetch run on into, as [`Pipeline`]'s `ahead`
/// works it out (none for a BT or BF over one instruction).
fn ahead_line(at: u32, delayed: bool) -> Option<u32> {
    // (From 20 up: from 24 always, from 20 if the fetch gets there in time,
    // [`FastCore::ahead_fill`].)
    if at & 0x1F < 20 || (delayed && at & 0x1F == 30) {
        return None;
    }
    Some((at & !0x1F).wrapping_add(0x20))
}

/// Decode the block at `pc` from what the instruction cache holds; `None` if its first
/// line is not there (or it starts with something the interpreter must run).
fn build<P: PhysMem>(bus: &CacheBus<P>, pc: u32, fpscr: u32) -> Option<Block> {
    let mut b = Block { pc, fpscr: fpscr & KEY, words: Vec::new(), ops: Vec::new(), acc: 0, counted: 0, br: None, delayed: false, can_take: false, always: false, skip: None, lines: Vec::new(), ahead: None, low: false, rte: false, memo: [Memo::NONE; 2], checks: Checks::NONE, older: None, p4: 0 };
    let word = |lines: &mut Vec<(u32, [u8; LINE])>, a: u32| -> Option<u16> {
        let l = a & !(LINE as u32 - 1);
        let data = match lines.iter().find(|x| x.0 == l) {
            Some(x) => x.1,
            None => {
                let d = *bus.ic_line(a)?;
                lines.push((l, d));
                d
            }
        };
        let o = (a as usize) & (LINE - 1);
        Some(u16::from_le_bytes([data[o], data[o + 1]]))
    };
    let push = |b: &mut Block, w: u16, op: Op| {
        let i = b.ops.len();
        let (acc, counted) = accesses(op);
        b.acc |= (acc as u64) << i;
        b.counted |= (counted as u64) << i;
        b.words.push(w);
        b.ops.push(op);
    };
    let mut a = pc;
    loop {
        if b.ops.len() >= MAX_INS {
            break;
        }
        let Some(w) = word(&mut b.lines, a) else { break };
        let op = decode_cached(w);
        if op.has_delay_slot() {
            let Some(sw) = word(&mut b.lines, a.wrapping_add(2)) else { break };
            let sop = decode_cached(sw);
            let ldc_sr = matches!(sop, Op::LoadSys { reg: Sys::Sr, .. } | Op::LoadSysInc { reg: Sys::Sr, .. });
            if sop.is_branch() || ldc_sr {
                // A slot illegal instruction: the interpreter raises it.
                break;
            }
            push(&mut b, w, op);
            push(&mut b, sw, sop);
            b.br = Some(b.ops.len() - 2);
            b.delayed = true;
            b.can_take = true;
            b.always = !matches!(op, Op::BtS { .. } | Op::BfS { .. });
            b.ahead = ahead_line(a, true);
            b.rte = op == Op::Rte;
            break;
        }
        if let Op::Bt { disp } | Op::Bf { disp } = op {
            if disp == 0 {
                let Some(sw) = word(&mut b.lines, a.wrapping_add(2)) else { break };
                b.skip = Some(sw);
            } else {
                b.ahead = ahead_line(a, false);
            }
            push(&mut b, w, op);
            b.br = Some(b.ops.len() - 1);
            b.can_take = true;
            break;
        }
        push(&mut b, w, op);
        if ends_block(op) {
            break;
        }
        a = a.wrapping_add(2);
    }
    if b.ops.is_empty() {
        return None;
    }
    let end = pc.wrapping_add(2 * b.ops.len() as u32);
    b.low = low(pc) || low(end);
    Some(b)
}

/// Whether the instruction cache still holds `b`'s code as it was decoded.
fn holds<P: PhysMem>(bus: &CacheBus<P>, b: &Block) -> bool {
    b.lines.iter().all(|(a, d)| bus.ic_line(*a) == Some(d))
}

// ----- schedules ---------------------------------------------------------------------------

/// A way out of a block: pipeline cycles from the entry's last issue to the exit's, the
/// state it leaves, and the performance-counter events counted.
struct Way {
    cyc: u64,
    carry: u32,
    events: Vec<(u8, u64)>,
    /// The events' number as a set ([`super::timing::EventSets`]), once generated code
    /// counts them that way.
    set: Option<u32>,
}

#[repr(C, align(64))]
struct Sched {
    // What entering a block reads comes first, in one host cache line, and what a fill
    // inside a chain reads ([`jit::fill_direct`]: a miss of the host's each time, when
    // the instruction cache's misses are what brings it there).
    /// The first and the last of `off`, and how many there are.
    first: u32,
    last: u32,
    len: u32,
    /// The block it is of, with its address, and the state it is entered in.
    bi: u32,
    pc: u32,
    entry: u32,
    /// The runs it has had, and whether generated code was tried.
    runs: u32,
    tried: bool,
    /// Its generated code (step 3), once it has run twice (the way in and the body are
    /// its first words).
    #[cfg(jit)]
    code: Option<jit::Compiled>,
    /// Each instruction's issue cycle after the entry's last issue.
    off: Vec<u32>,
    /// Instructions whose first access comes too soon after an RTE: it waits two cycles.
    xmask: u64,
    /// Instructions timed as making no operand access ([`walk`]'s `noacc`): generated
    /// code leaves them to the helper, which finds out whether that holds.
    noacc: u64,
    /// Falling through (not taken), and taken.
    ways: [Option<Way>; 2],
}

#[cfg(jit)]
const _: () = assert!(std::mem::offset_of!(Sched, code) + std::mem::offset_of!(jit::Compiled, body) + 8 <= 64);

/// Time `upto` instructions of `b` on `tp` from state `k`, the last issue in cycle `base`,
/// with the branch taken if `taken`, counting no operand access for the instructions in
/// `noacc`. Issue cycles (from `base`) go to `off`, accesses that wait after an RTE to
/// `xmask`. Leaves `tp` after the last, with the events counted in `tp.events`.
#[allow(clippy::too_many_arguments)]
fn walk(tp: &mut Pipeline, b: &Block, k: &Carry, base: u64, noacc: u64, upto: usize, taken: bool, mut off: Option<&mut Vec<u32>>, xmask: &mut u64) {
    tp.set_carry_at(k, base, 0);
    tp.events = [0; 64];
    tp.take_static_held();
    let mut f = b.fpscr;
    for i in 0..upto {
        let (w, op) = (b.words[i], b.ops[i]);
        let at = b.pc.wrapping_add(2 * i as u32);
        let access = b.acc >> i & 1 != 0 && noacc >> i & 1 == 0;
        let c = tp.issue_static(w, op, f, at, access, b.counted >> i & 1 != 0);
        if tp.take_static_held() > 0 {
            *xmask |= 1 << i;
        }
        if let Some(o) = off.as_deref_mut() {
            o.push((c - base) as u32);
        }
        f = mode_after(op, f);
        if taken && Some(i) == b.br {
            tp.taken_static(b.delayed);
            if let Some(sw) = b.skip {
                tp.annul_static(sw, decode_cached(sw), at.wrapping_add(2));
            }
        }
    }
}

/// Interning pipeline states: each distinct [`Carry`] gets a number.
struct Carries {
    all: Vec<Carry>,
    ids: HashMap<Carry, u32, Fx>,
    /// For each: when a branch target's fetch is due after the last issue, if it is one.
    due: Vec<Option<u8>>,
}

impl Carries {
    fn intern(&mut self, k: Carry) -> u32 {
        if let Some(&i) = self.ids.get(&k) {
            return i;
        }
        let i = self.all.len() as u32;
        self.due.push(k.target_due());
        self.all.push(k.clone());
        self.ids.insert(k, i);
        i
    }
}

fn way_of(tp: &Pipeline, carries: &mut Carries) -> Way {
    let events = tp.events.iter().enumerate().filter(|(_, e)| **e != 0).map(|(m, e)| (m as u8, *e)).collect();
    Way { cyc: tp.cycle() - CARRY_BASE, carry: carries.intern(tp.carry()), events, set: None }
}

fn make_sched(tp: &mut Pipeline, carries: &mut Carries, b: &Block, carry: u32, noacc: u64) -> Sched {
    let k = carries.all[carry as usize].clone();
    let mut s = Sched { bi: 0, pc: b.pc, entry: carry, off: Vec::new(), xmask: 0, ways: [None, None], #[cfg(jit)] code: None, runs: 0, tried: false, first: 0, last: 0, len: 0, noacc };
    if !b.always {
        let mut off = Vec::with_capacity(b.ops.len());
        walk(tp, b, &k, CARRY_BASE, noacc, b.fall_len(), false, Some(&mut off), &mut s.xmask);
        s.ways[0] = Some(way_of(tp, carries));
        s.off = off;
    }
    if b.can_take {
        let mut off = Vec::with_capacity(b.ops.len());
        walk(tp, b, &k, CARRY_BASE, noacc, b.ops.len(), true, Some(&mut off), &mut s.xmask);
        s.ways[1] = Some(way_of(tp, carries));
        s.off = off;
    }
    (s.first, s.last, s.len) = (s.off.first().copied().unwrap_or(0), s.off.last().copied().unwrap_or(0), s.off.len() as u32);
    s
}

// ----- the timer blocks run with ------------------------------------------------------------

fn is_counter(a: u32) -> bool {
    matches!(a & !3, PMCR1 | PMCR2 | PMCTR1H..=PMCTR2L)
}

/// The timer for an instruction run from a schedule: the bus hears its issue cycle before
/// its first access; the wait after an RTE is put on its first access if the schedule
/// says so; accesses to the CPU's own registers and to the instruction cache are noted;
/// the performance counters are answered from the schedule so far.
struct FastTimer<'a> {
    real: &'a mut Pipeline,
    tp: &'a mut Pipeline,
    b: &'a Block,
    entry: &'a Carry,
    /// The block's entry (the last issue before it).
    base: u64,
    /// Bus holds by this instruction's issue.
    held: u64,
    now: u64,
    idx: usize,
    /// It is the slot of a taken branch.
    taken: bool,
    noacc: u64,
    xmask: u64,
    time_set: bool,
    replay_done: bool,
    made_access: bool,
    made_p4: bool,
    /// It made an access to a TLB or cache array.
    made_array: bool,
    /// Cycles the performance counters' registers held it for.
    extra_hold: u64,
    /// What the next fetches find may have changed (CCR, the instruction cache's arrays).
    stop: bool,
}

impl FastTimer<'_> {
    #[inline(always)]
    fn time<B: Bus>(&mut self, bus: &mut B) {
        if !self.time_set {
            bus.set_time(self.now);
            self.time_set = true;
        }
    }

    /// Whether the instruction's access waits after an RTE, for one its schedule has as
    /// making none ([`Block::p4`]): as the schedule with the access would have it.
    #[cold]
    fn xmask_with_access(&mut self) -> bool {
        let mut x = 0;
        walk(self.tp, self.b, self.entry, self.base, self.noacc & !(1 << self.idx), self.idx + 1, self.taken, None, &mut x);
        x >> self.idx & 1 != 0
    }

    #[cold]
    fn counters<B: Bus>(&mut self, bus: &mut B, a: u32, write: Option<(u32, u32)>) -> Option<u32> {
        // (A program that watches the time reads a counter each time round, and needs
        // no more than the clock for it.)
        // (The check copies the whole pipeline: one read in some sixty, by the clock.)
        #[cfg(debug_assertions)]
        let as_replayed = (write.is_none() && self.now % 61 == 0).then(|| {
            self.walk_here();
            self.tp.answer_counters(&mut self.real.clone(), self.held + self.extra_hold, bus, a, None)
        });
        if write.is_none()
            && let Some((v, hold)) = self.real.answer_time(self.now + self.extra_hold, bus, a)
        {
            #[cfg(debug_assertions)]
            if let Some(r) = as_replayed {
                assert_eq!(r, (Some(v), hold), "a counter's read at {a:08x}");
            }
            self.extra_hold += hold;
            return Some(v);
        }
        self.walk_here();
        let (v, hold) = self.tp.answer_counters(self.real, self.held + self.extra_hold, bus, a, write);
        self.extra_hold += hold;
        v
    }

    /// The scratch pipeline as the block stands with this instruction issued.
    fn walk_here(&mut self) {
        let mut x = 0;
        walk(self.tp, self.b, self.entry, self.base, self.noacc | 1 << self.idx, self.idx + 1, self.taken, None, &mut x);
    }
}

impl Timer for FastTimer<'_> {
    const ON: bool = true;
    fn fetch<B: Bus>(&mut self, _: &mut B, _: u32) {
        unreachable!("the fast core fetches from its blocks")
    }
    fn issue<B: Bus>(&mut self, _: &Cpu, _: &mut B, _: u16, _: Op, _: u32) {
        unreachable!("the fast core issues from its schedules")
    }
    fn done<B: Bus>(&mut self, _: &mut B) {
        unreachable!()
    }
    fn taken(&mut self, _: bool) {
        unreachable!()
    }
    fn ahead<B: Bus>(&mut self, _: &mut B, _: u32, _: bool) {
        unreachable!()
    }
    fn annul(&mut self, _: u16, _: Op, _: u32) {
        unreachable!()
    }
    fn exception(&mut self, _: u32) {
        unreachable!()
    }
    #[inline(always)]
    fn access<B: Bus>(&mut self, bus: &mut B, _: bool, a: u32) {
        self.time(bus);
        self.made_access = true;
        if !self.replay_done {
            self.replay_done = true;
            let wait = if self.noacc >> self.idx & 1 != 0 { self.xmask_with_access() } else { self.xmask >> self.idx & 1 != 0 };
            if wait {
                bus.delay(2);
            }
        }
        if (0xF000_0000..0xF200_0000).contains(&a) {
            self.stop = true;
        }
        self.made_array |= (0xF000_0000..0xF800_0000).contains(&a);
    }
    fn p4_read<B: Bus>(&mut self, bus: &mut B, a: u32) -> Option<u32> {
        self.time(bus);
        self.made_p4 = true;
        if is_counter(a) { self.counters(bus, a, None) } else { None }
    }
    fn p4_write<B: Bus>(&mut self, bus: &mut B, a: u32, n: u32, v: u32) -> bool {
        self.time(bus);
        self.made_p4 = true;
        if a & !3 == CCR {
            self.stop = true;
        }
        is_counter(a) && self.counters(bus, a, Some((n, v))).is_some()
    }
}

// ----- the core ------------------------------------------------------------------------------

/// What the fast core did.
#[derive(Clone, Copy, Debug, Default)]
pub struct FastStats {
    /// Blocks run from their schedules to a way out that was not a chain's (those are not
    /// counted), and all blocks' instructions.
    pub blocks: u64,
    pub instructions: u64,
    /// Steps the interpreter ran, and why the fast core left each to it: not privileged
    /// (or faults off, or an odd PC), no block (its first line not in the cache, or a
    /// slot illegal instruction), the first 64 KB of RAM, a fetch running on into a line
    /// not in the cache, a target waiting for a fill, a fetch's wait still to be taken, a
    /// block ending with an RTE entered with SR.BL clear, what comes within
    /// `EARLY_WINDOW` after an access to a P4 register that held, or a target fetched
    /// early.
    pub steps_ref: u64,
    pub why: [u64; 9],
    /// Blocks decoded, schedules worked out, pipeline states met.
    pub decoded: u64,
    pub schedules: u64,
    pub states: u64,
    /// Inside blocks: exceptions; stops at a step boundary (a write outside memory with an
    /// interrupt to take, the step budget, an event with one, a change to the instruction
    /// cache); blocks timed again for an access to the CPU's own registers.
    pub faults: u64,
    pub stops: [u64; 4],
    pub retimed: u64,
    /// Generated code: blocks compiled, block runs entered in it, and runs handed back to
    /// the block interpreter part way.
    pub compiled: u64,
    pub compiled_runs: u64,
    pub handed_back: u64,
    /// Ways out linked to their successors.
    pub links: u64,
    /// Blocks entered from Rust (not by a chain), and why one did not start in generated
    /// code: the FPU disabled, its schedule's first run, no code for it (not worth it, or
    /// not compilable), something that could end the run inside it.
    pub entered: u64,
    pub uncompiled: [u64; 4],
    /// Instructions the block interpreter ran, and those generated code called the helper
    /// for.
    pub interpreted: u64,
    pub helped: u64,
    /// Taken branches whose fetch ran on into a line not in the cache, which the block
    /// interpreter filled.
    pub cuts: u64,
    /// Blocks entered by filling their first line (an instruction-cache miss the fast core
    /// took itself).
    pub fills: u64,
    /// Blocks entered at a delayed branch in a line's last word, by filling the next line
    /// for its slot ([`FastCore::slot_fill`]).
    pub slot_fills: u64,
    /// Targets that waited for a fill going in, taken by the fast core, and the times a
    /// chain was there (or was made) for such a wait when Rust took one.
    pub waits: u64,
    pub wait_links: u64,
    /// Fills made where a chain went on (`jit::fill_direct`; they are among `fills`).
    pub chain_fills: u64,
    /// Chains that could not be linked (an indirect way's slots all in use), and generated
    /// code's bytes.
    pub link_fails: u64,
    /// Blocks found to hold again after a change to one of their lines.
    pub revalidated: u64,
    pub code_used: u64,
}

pub struct FastCore {
    /// The last instruction run was held by its access to a P4 register, and a branch may come within
    /// `EARLY_WINDOW`: what does is the interpreter's ([`Pipeline::held_by_access`]).
    held_early: bool,
    blocks: Vec<Block>,
    by_pc: HashMap<(u32, u32), u32, Fx>,
    /// The blocks last found, by address: (PC, FPSCR's mode bits, block).
    near: Box<[(u32, u32, u32); NEAR]>,
    scheds: Vec<Sched>,
    sched_of: HashMap<(u32, u32, u64), u32, Fx>,
    carries: Carries,
    tp: Box<Pipeline>,
    /// The pipeline as the fast core keeps it: its state, the cycle of its last issue, the
    /// bus holds; the fetch's history.
    cyc: u64,
    held: u64,
    carry: u32,
    recent: Box<[u64; HIST]>,
    recent_at: usize,
    fetch_from: (u64, u32),
    ifill_end: u64,
    /// A fill [`FastCore::fill`] made for the block being run, until its first instruction
    /// is over: the block and the run's base, when the data was in, the hold taken for it,
    /// and the fetch state before (for an exception in that instruction, which the
    /// pipeline times).
    filled: Option<((usize, u64), u64, u64, (u64, u32), u64)>,
    /// Which of the two is up to date: the fast core's pipeline, the machine's.
    fast_valid: bool,
    pipe_valid: bool,
    pub stats: FastStats,
    /// Print each block run and each step left to the interpreter (for the lockstep tests).
    pub trace: bool,
    /// Run blocks with generated code where there is some (step 3); the block interpreter
    /// alone otherwise.
    pub jit: bool,
    /// Never chain one block's generated code into the next (for finding a fault in the
    /// chains: `ACCUCAST_NO_CHAIN`).
    pub no_chain: bool,
    #[cfg(jit)]
    code: Option<jit::Code>,
    /// Generated code's ways out that can be chained ([`jit::LinkSite`]), the one the last
    /// block run left by unlinked (linked if the next block entered is compiled), and
    /// whether chains may run at all (not while each block is looked at).
    #[cfg(jit)]
    sites: Vec<jit::LinkSite>,
    /// The table of indirect ways' targets past their slots ([`jit::Ind`]).
    #[cfg(jit)]
    ind: Box<[jit::Ind]>,
    pending: Option<u32>,
    /// With `pending`, when it is a chain whose checks failed: the block the chain leads
    /// to (its number plus one; 0: none).
    hint: u32,
    chain: bool,
    /// A chain has been made into a block in low memory: made only while nothing is
    /// watched for there, and all generated code goes if a run then does watch.
    low_links: bool,
    /// Room for a pipeline state being looked up.
    scratch: Carry,
    /// The instruction cache's mode (CCR's ICE and IIX) that the generated code is for.
    ic_mode: u32,
    /// Whether the generated code counts the performance-counter events ([`jit::Code::events`]).
    counting: bool,
    /// The operand cache's mode that the generated code is for.
    hits: Hits,
    /// Count them whether a counter runs or not (for comparing event totals with the
    /// interpreter's).
    pub always_count: bool,
    /// [`FastCore::target_wait`]'s last wait in the block entry in hand: when the target
    /// is due after it, and the wait.
    last_wait: Option<(u8, u8)>,
    /// A fill for the first line of the block at this PC that a chain made
    /// (`jit::fill_direct`) without being able to go on after it: when its data was in.
    /// The next block entry takes it as its own.
    prefilled: Option<(u32, u64)>,
    /// [`FastCore::target_wait`]'s last answers: (state, the target's later due, the state
    /// with it).
    waited: Vec<(u32, u8, u32)>,
    /// For [`FastCore::slot_fill`]: a delayed branch (its word and FPU mode) issued from a
    /// state, the cycle it issues in after the last issue and when its slot is due after
    /// it; the last answers, by state and word.
    slot_due: Vec<(u32, u16, u8, u32, u8)>,
    /// The table of event sets generated code counts in ([`super::timing::EventSets`]):
    /// its token and how many sets it had when the last was entered ((0, 0): none yet).
    ev: (u64, usize),
    /// [`CacheBus::ic_epoch`] as last seen: when it moves, every block's checks are worked
    /// out anew and every chain is undone.
    epoch: u64,
}

impl Default for FastCore {
    fn default() -> Self {
        Self::new()
    }
}

/// [`FastCore::clear_ahead`] for a run whose schedule has its last issue `end` cycles
/// after the entry's and `len` instructions.
#[inline]
fn clear_ahead_at(r: &Run, q: &Quiet, n: u64, end: u32, len: u64) -> bool {
    let last = r.base + end as u64 + r.held;
    !r.io && !r.ic && last < q.until && last < r.dl && n + r.steps + len <= q.max
}

/// A block run in progress: the block interpreter's state, which generated code hands
/// back to it at any step.
#[derive(Clone, Copy)]
struct Run {
    bi: usize,
    si: usize,
    entry: u32,
    /// The entry's last issue cycle, the bus holds so far, the devices' next deadline.
    base: u64,
    held: u64,
    dl: u64,
    /// The next instruction, the steps begun, the instructions whose access the pipeline
    /// does not count.
    i: usize,
    steps: u64,
    noacc: u64,
    /// The branch was taken (`i` is its slot), it was RTE, and where it goes.
    taken: bool,
    rte: bool,
    target: u32,
    /// The step before wrote outside memory, or changed what the next fetches find.
    io: bool,
    ic: bool,
    /// The line the block's taken branch has the fetch run on into was not in the cache
    /// when it was entered ([`FastCore::block_at`]): the block interpreter runs it and
    /// fills the line at the branch.
    #[allow(dead_code)]
    cut: bool,
    /// The last issue cycle and whether the bus has been told it; the fetches made.
    last_now: u64,
    last_set: bool,
    fetches: u64,
    /// `Cpu::insns` at the block's entry (generated code counts from there).
    insns0: u64,
    /// The block's slot is in a line the fast core filled on its entry
    /// ([`FastCore::slot_fill`]): when its data was in, for the hold the slot's issue
    /// takes. Then, once taken: that, the hold, and the fetch's state before it (for an
    /// exception in the slot, which the interpreter times with the fill's wait).
    slot: Option<u64>,
    slot_took: Option<(u64, u64, (u64, u32), u64)>,
}

impl Run {
    /// The run is of schedule `si`'s block, entered in its state: what generated code,
    /// chained into the block, leaves to its calls into Rust to say.
    #[cfg(jit)]
    #[inline]
    fn is(&mut self, core: &FastCore, si: u32) {
        let s = &core.scheds[si as usize];
        (self.bi, self.si, self.entry, self.noacc) = (s.bi as usize, si as usize, s.entry, s.noacc);
    }
}

enum Ran {
    /// The interpreter is to run the step.
    Ref(usize),
    Ok { stop: bool },
    Reset(u32),
}

impl FastCore {
    pub fn new() -> Self {
        Self {
            held_early: false,
            blocks: Vec::new(),
            by_pc: HashMap::default(),
            near: vec![(1, 0, 0); NEAR].try_into().unwrap(),
            scheds: Vec::new(),
            sched_of: HashMap::default(),
            carries: Carries { all: Vec::new(), ids: HashMap::default(), due: Vec::new() },
            tp: Box::new(Pipeline::new()),
            cyc: 0,
            held: 0,
            carry: 0,
            recent: vec![0; HIST].try_into().unwrap(),
            recent_at: 8,
            fetch_from: (0, 0),
            ifill_end: 0,
            filled: None,
            fast_valid: false,
            pipe_valid: true,
            stats: FastStats::default(),
            trace: false,
            jit: true,
            no_chain: false,
            #[cfg(jit)]
            code: None,
            #[cfg(jit)]
            sites: Vec::new(),
            #[cfg(jit)]
            ind: vec![jit::IND_EMPTY; 1 << jit::IND_BITS].into_boxed_slice(),
            pending: None,
            hint: 0,
            chain: false,
            low_links: false,
            ev: (0, 0),
            ic_mode: 0,
            counting: false,
            hits: Hits::default(),
            always_count: false,
            last_wait: None,
            prefilled: None,
            waited: vec![(u32::MAX, 0, 0); WAITED],
            slot_due: vec![(u32::MAX, 0, 0, 0, 0); SLOT_DUE],
            epoch: 0,
            scratch: Carry::default(),
        }
    }

    /// Take the pipeline's state from the machine's.
    fn sync_from(&mut self, pipe: &Pipeline) {
        pipe.carry_into(&mut self.scratch);
        self.carry = match self.carries.ids.get(&self.scratch) {
            Some(&i) => i,
            None => self.carries.intern(self.scratch.clone()),
        };
        self.cyc = pipe.cycle();
        self.held = pipe.held();
        let f = pipe.fetch_state();
        self.recent[..8].copy_from_slice(&f.recent);
        (self.recent_at, self.fetch_from, self.ifill_end) = (8, f.from, f.ifill_end);
        self.fast_valid = true;
    }

    fn fetch_state(&self) -> FetchState {
        let recent = self.recent[self.recent_at - 8..self.recent_at].try_into().unwrap();
        FetchState { recent, from: self.fetch_from, ifill_end: self.ifill_end }
    }

    /// Hand the pipeline back to the machine's.
    fn materialize(&mut self, pipe: &mut Pipeline) {
        if !self.pipe_valid {
            pipe.set_carry_at(&self.carries.all[self.carry as usize], self.cyc, self.held);
            pipe.set_fetch_state(&self.fetch_state());
            self.pipe_valid = true;
        }
    }

    #[inline(always)]
    fn push_recent(&mut self, t: u64) {
        if self.recent_at == HIST {
            self.compact_recent();
        }
        self.recent[self.recent_at] = t;
        self.recent_at += 1;
    }

    /// The fetch history's last eight records back to its start.
    #[cold]
    fn compact_recent(&mut self) {
        self.recent.copy_within(self.recent_at - 8..self.recent_at, 0);
        self.recent_at = 8;
    }

    /// A quiet run ([`Quiet`]), blocks from their schedules where they can be.
    pub fn quiet<P: PhysMem>(&mut self, cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, q: &Quiet) -> QuietEnd {
        self.quiet_inner::<P, false>(cpu, bus, pipe, q, &mut |_, _, _, _| {})
    }

    /// [`FastCore::quiet`], with the machine's state handed to `each` after every block and
    /// every step left to the interpreter (the pipeline written back first), with the steps
    /// taken so far: for holding the fast core to the interpreter block by block.
    pub fn quiet_each<P: PhysMem>(&mut self, cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, q: &Quiet, each: &mut Each<'_, P>) -> QuietEnd {
        self.quiet_inner::<P, true>(cpu, bus, pipe, q, each)
    }

    fn quiet_inner<P: PhysMem, const EACH: bool>(&mut self, cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, q: &Quiet, each: &mut Each<'_, P>) -> QuietEnd {
        if pipe.tracks_blocks() {
            return quiet_ref(cpu, bus, pipe, q);
        }
        if q.watch_low && self.low_links {
            // Chains lead into low memory past what this run must look at: start over.
            let fresh = Self { trace: self.trace, jit: self.jit, no_chain: self.no_chain, stats: self.stats, always_count: self.always_count, ..Self::new() };
            *self = fresh;
        }
        // The machine's pipeline is where the run starts from.
        (self.fast_valid, self.pipe_valid) = (false, true);
        (self.pending, self.hint, self.chain) = (None, 0, !EACH && !self.trace && !self.no_chain);
        let mut q = *q;
        let q = &mut q;
        let mut n = 0;
        let mut first = true;
        let end = loop {
            if EACH && !first {
                self.materialize(pipe);
                each(cpu, bus, pipe, n);
            }
            first = false;
            let now = if self.pipe_valid { pipe.now() } else { self.cyc + self.held };
            if now >= q.until && !resume(cpu, bus, q, now) {
                break None;
            }
            if !go_on(cpu, now, n, q) {
                break None;
            }
            match self.run_block(cpu, bus, pipe, q, &mut n) {
                Ran::Ok { stop } => {
                    let now = if self.pipe_valid { pipe.now() } else { self.cyc + self.held };
                    if stop || cpu.sr & GATE != q.gate || (bus.mem.io_writes() != q.io && !resume_io(cpu, bus, q, now)) {
                        break None;
                    }
                }
                Ran::Reset(pc) => break Some(pc),
                Ran::Ref(why) => {
                    if self.trace {
                        eprintln!("  ref step at {:08x} ({why})", cpu.pc);
                    }
                    self.stats.why[why] += 1;
                    self.stats.steps_ref += 1;
                    self.materialize(pipe);
                    let r = ref_step(cpu, bus, pipe);
                    if why == 6 {
                        // Its fetch found the line `FastCore::fill` had filled: no hit.
                        bus.stats.ic_hits -= 1;
                    }
                    self.fast_valid = false;
                    n += 1;
                    if r.is_some() {
                        break r;
                    }
                    if cpu.sr & GATE != q.gate || (bus.mem.io_writes() != q.io && !resume_io(cpu, bus, q, pipe.now())) {
                        break None;
                    }
                }
            }
        };
        self.materialize(pipe);
        // (The pipeline has the hold already: `one`.)
        self.held_early = false;
        if EACH {
            each(cpu, bus, pipe, n);
        }
        QuietEnd { steps: n, reset: end }
    }

    /// The block at `pc`, decoded (again) if the cache holds other code than it was made
    /// from, and whether the line its taken branch's fetch runs on into is not in the
    /// cache: that is the branch's business alone ([`Timer::ahead`] is called for it and
    /// for no instruction before it), a fill the block interpreter makes there
    /// ([`FastCore::ahead_fill`]). `Err` with why the interpreter must run the step: there
    /// is no block (1).
    #[inline]
    fn block_at<P: PhysMem>(&mut self, bus: &CacheBus<P>, pc: u32, fpscr: u32, hint: u32) -> Result<(usize, bool), usize> {
        let mode = fpscr & KEY;
        let slot = (pc >> 1) as usize % NEAR;
        // The block a chain that was left led to (`hint`, its number plus one), if it is
        // the one: the table need not be read then.
        let hinted = hint != 0 && {
            let b = &self.blocks[hint as usize - 1];
            (b.pc, b.fpscr) == (pc, mode)
        };
        let (npc, nmode, nb) = if hinted { (pc, mode, hint - 1) } else { self.near[slot] };
        let bi = if npc == pc && nmode == mode {
            nb as usize
        } else {
            let bi = self.find(bus, pc, fpscr).ok_or(1usize)?;
            self.near[slot] = (pc, mode, bi as u32);
            bi
        };
        let b = &mut self.blocks[bi];
        if !current(bus, b) {
            if !holds(bus, b) {
                // Its first line gone from the cache: there is nothing to decode.
                if bus.ic_line(pc).is_none() {
                    return Err(1);
                }
                let bi = self.find(bus, pc, fpscr).ok_or(1usize)?;
                self.near[slot] = (pc, mode, bi as u32);
                return self.block_at(bus, pc, fpscr, 0);
            }
            self.stats.revalidated += 1;
            b.checks = Checks::of(bus, b);
        }
        Ok((bi, false))
    }

    /// [`FastCore::block_at`] without the table: decode the block if it is not known or the
    /// cache holds other code.
    fn find<P: PhysMem>(&mut self, bus: &CacheBus<P>, pc: u32, fpscr: u32) -> Option<usize> {
        let key = (pc, fpscr & KEY);
        // The block last decoded there, or one decoded before it from the code the cache
        // holds now.
        let last = self.by_pc.get(&key).copied();
        let mut at = last;
        while let Some(i) = at {
            if holds(bus, &self.blocks[i as usize]) {
                return Some(i as usize);
            }
            at = self.blocks[i as usize].older;
        }
        let mut b = build(bus, pc, fpscr)?;
        b.older = last;
        self.stats.decoded += 1;
        let i = self.blocks.len();
        self.blocks.push(b);
        self.by_pc.insert(key, i as u32);
        Some(i)
    }

    fn sched(&mut self, bi: usize, carry: u32, noacc: u64) -> usize {
        // (The block's notes are of the schedules it is entered with: [`Block::p4`].)
        let usual = noacc == self.blocks[bi].p4;
        if usual {
            for m in &self.blocks[bi].memo {
                if m.carry == carry {
                    return m.si as usize;
                }
            }
        }
        let si = match self.sched_of.get(&(bi as u32, carry, noacc)) {
            Some(&s) => s as usize,
            None => {
                let mut s = make_sched(&mut self.tp, &mut self.carries, &self.blocks[bi], carry, noacc);
                s.bi = bi as u32;
                self.stats.schedules += 1;
                self.stats.states = self.carries.all.len() as u64;
                let si = self.scheds.len();
                self.scheds.push(s);
                self.sched_of.insert((bi as u32, carry, noacc), si as u32);
                si
            }
        };
        if usual {
            let memo = Memo::of(carry, si, &self.scheds[si]);
            let m = &mut self.blocks[bi].memo;
            m[1] = m[0];
            m[0] = memo;
        }
        si
    }

    /// [`FastCore::sched`] for a block's entry in state `carry`, with what the entry needs
    /// of the schedule.
    #[inline]
    fn sched_memo(&mut self, bi: usize, carry: u32) -> Memo {
        let m = &self.blocks[bi].memo;
        if m[0].carry == carry {
            return m[0];
        }
        if m[1].carry == carry {
            return m[1];
        }
        self.sched(bi, carry, self.blocks[bi].p4);
        self.blocks[bi].memo[0]
    }

    /// Put the machine's pipeline where it is after the first `k` instructions of the
    /// block (`taken`: its branch was taken), `held` the holds by then.
    #[allow(clippy::too_many_arguments)]
    fn materialize_prefix(&mut self, pipe: &mut Pipeline, bi: usize, entry: u32, base: u64, noacc: u64, k: usize, taken: bool, held: u64) {
        let mut x = 0;
        walk(&mut self.tp, &self.blocks[bi], &self.carries.all[entry as usize], base, noacc, k, taken, None, &mut x);
        pipe.set_carry_at(&self.tp.carry(), self.tp.cycle(), held);
        for (e, d) in pipe.events.iter_mut().zip(self.tp.events.iter()) {
            *e = e.wrapping_add(*d);
        }
        pipe.set_fetch_state(&self.fetch_state());
        (self.pipe_valid, self.fast_valid) = (true, false);
    }

    /// Give up all generated code: blocks are compiled again as they run.
    #[cfg(jit)]
    fn drop_code(&mut self) {
        for s in &mut self.scheds {
            (s.code, s.tried, s.runs) = (None, false, 0);
        }
        for b in &mut self.blocks {
            for m in &mut b.memo {
                m.code = None;
            }
        }
        self.sites.clear();
        self.ind.fill(jit::IND_EMPTY);
        (self.pending, self.hint) = (None, 0);
    }

    /// Whether generated code must count the performance-counter events: while a counter
    /// runs, or always if [`FastCore::always_count`] says so.
    #[inline]
    pub(super) fn wants_events(&self, pipe: &Pipeline) -> bool {
        self.always_count || pipe.counting()
    }

    /// Run the block at the PC from its schedule, or say why the interpreter must run the step.
    fn run_block<P: PhysMem>(&mut self, cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, q: &mut Quiet, n: &mut u64) -> Ran {
        if bus.ic_epoch != self.epoch {
            // All lines changed (ICI, or the cache switched or indexed anew), or their
            // contents' numbers: no block holds until it is looked at again, its lines may
            // have other places, and the chains, which check the old places and numbers,
            // are all undone.
            self.epoch = bus.ic_epoch;
            for b in &mut self.blocks {
                b.checks = Checks::NONE;
            }
            #[cfg(jit)]
            {
                // Generated code itself has places in the cache in it (the line a taken
                // branch runs on into): with the cache switched or indexed anew it is all
                // given up, and blocks are compiled again as they run.
                let mode = bus.ccr() & (super::cache::ccr::ICE | super::cache::ccr::IIX);
                if mode != self.ic_mode {
                    self.ic_mode = mode;
                    self.drop_code();
                } else if let Some(code) = self.code.as_mut() {
                    for s in &mut self.sites {
                        jit::unlink(code, s);
                    }
                    self.ind.fill(jit::IND_EMPTY);
                }
            }
        }
        // A way out of the block before, still to be linked if this one runs compiled; and
        // the block it led to, if it was a chain whose checks failed.
        let mut link = self.pending.take();
        let hint = std::mem::take(&mut self.hint);
        self.last_wait = None;
        self.stats.entered += 1;
        let pc = cpu.pc;
        let pre = self.prefilled.take();
        debug_assert!(pre.is_none_or(|(at, _)| at == pc));
        // (Code at an address that is translated is the interpreter's: a block is found
        // by its address and by what the instruction cache holds, not by a page.)
        if cpu.sr & sr::MD == 0 || pc & 1 != 0 || !cpu.faults || (bus.mmu_on() && super::mmu::Mmu::area(pc)) {
            return Ran::Ref(0);
        }
        // A branch after an access to P4 that held, or its target: the interpreter's. So
        // is what follows an access to a TLB or cache array until it is classed and a
        // slow one's window is over (`Bsc::array`).
        let now = if self.pipe_valid { pipe.now() } else { self.cyc + self.held };
        if pre.is_none() && (std::mem::take(&mut self.held_early) || (!self.fast_valid && pipe.early_pending()) || bus.array_busy(now)) {
            self.materialize(pipe);
            return Ran::Ref(8);
        }
        // (A first line that is not in the cache is seen at once: no block holds then,
        // and none need be looked at before the fill.)
        let at = if pre.is_some() || bus.ic_missing(pc) { Err(1) } else { self.block_at(bus, pc, cpu.fpscr, hint) };
        // No block, no line that holds the PC and none to fill (the instruction cache off,
        // or code where it caches nothing, such as P2): the interpreter's step, as below
        // (`slot_fill` finds no line), without first taking the pipeline's state from the
        // machine's, which the step makes stale again. (A game that loads with the cache off
        // runs millions of these.)
        if matches!(at, Err(1)) && pre.is_none() && !bus.ic_missing(pc) && bus.ic_line(pc).is_none() {
            return Ran::Ref(1);
        }
        if !self.fast_valid {
            self.sync_from(pipe);
        }
        // The state the block before left, which a wait for the cache may change.
        let left = self.carry;
        // When a fill for the block's first line, made here, had its data in.
        let mut filled = None;
        // The slot of a delayed branch that has the line's last word, in a line not in the
        // cache.
        let mut slot = None;
        let (bi, cut) = match at {
            Ok(found) => found,
            Err(1) if pre.is_none() && !bus.ic_missing(pc) => match self.slot_fill(cpu, bus, pipe, pc, q, hint) {
                Ok((found, data)) => {
                    slot = Some(data);
                    found
                }
                Err(why) => return Ran::Ref(why),
            },
            Err(1) => {
                let made = match pre {
                    // The fill is made: what `fill` does after it.
                    Some((_, data)) => match self.block_at(bus, pc, cpu.fpscr, hint) {
                        Ok(found) if !self.refused(found.0, cpu.sr, q) => {
                            bus.bsc.fetched = None;
                            Ok((found, data))
                        }
                        _ => Err(6),
                    },
                    None => self.fill(bus, pipe, pc, cpu.fpscr, cpu.sr, q, hint),
                };
                match made {
                    Ok((found, data)) => {
                        filled = Some(data);
                        found
                    }
                    Err(why) => return Ran::Ref(why),
                }
            }
            Err(why) => return Ran::Ref(why),
        };
        if q.watch_low && self.blocks[bi].low {
            return Ran::Ref(2);
        }
        if self.refused(bi, cpu.sr, q) {
            return Ran::Ref(7);
        }
        // A fetch that went to the bus and whose wait the next issue takes (the slot a
        // BT/S or BF/S that was not taken fetches all the same, filling its line).
        if bus.bsc.fetched.is_some() {
            return Ran::Ref(5);
        }
        if !self.fast_valid {
            self.sync_from(pipe);
        }
        if !self.target_wait(pipe, filled.is_none()) {
            return Ran::Ref(4);
        }
        // A chain into this block that was left because the target has to wait for a fill
        // going in can have a chain for that wait (`jit::link_wait`): from the code of the
        // state the way left to the code of the state entered.
        let mut waited: Option<(u32, u8, u8)> = None;
        // A way out not linked yet into a target that waits for a fill going in: it is
        // linked to the code of the state it leaves (whose entry takes the wait by its
        // chain for it) rather than to this one (`run_compiled`).
        let mut link_left: Option<u32> = None;
        if self.carry != left {
            #[cfg(jit)]
            if let (Some(id), Some((later, wait)), None) = (link, self.last_wait, filled) {
                if id & jit::FAILED != 0 && hint as usize == bi + 1 {
                    waited = Some((left, later, wait));
                } else if id & jit::FAILED == 0 {
                    waited = Some((left, later, wait));
                    link_left = Some(id);
                }
            }
            // Entered in another state than the way out leaves: not one to link here.
            link = None;
        }
        let due = self.carries.due[self.carry as usize];
        let entry = self.carry;
        if self.trace {
            let b = &self.blocks[bi];
            eprintln!("  block {:08x} {} insns {:04x?} entered in {:?} at {}+{}", b.pc, b.ops.len(), b.words, self.carries.all[entry as usize], self.cyc, self.held);
        }
        let memo = self.sched_memo(bi, entry);
        let si = memo.si as usize;
        let base = self.cyc;
        if let Some(d) = due {
            self.fetch_from = ((base + d as u64 + self.held).saturating_sub(1), pc & !3);
        }
        if let Some(data) = filled {
            // An instruction-cache miss holds everything: the instruction issues where its
            // schedule has it, and the pipeline is held to the cycle after its word was in
            // (`Pipeline::issue`).
            // A late target's data is in for the issue later ([`TARGET_LATE`]).
            let now = base + memo.first as u64 + self.held;
            let data_late = self.target_late(entry);
            let late = (data + data_late + 1).saturating_sub(now);
            self.filled = Some(((bi, base), data, late, self.fetch_from, self.ifill_end));
            self.held += late;
            self.ifill_end = data + super::bsc::FILL_REST;
            self.fetch_from = (data + data_late, pc & !3);
            self.stats.fills += 1;
        }
        // Holds the bus made that the first issue takes: an exception's (its access waited
        // before it raised), the interpreter's `Pipeline::issue` takes them there too.
        self.held += bus.take_hold() as u64;
        let held = self.held;
        // The first fetch is through the cache: nothing is read ahead of uncached code.
        bus.bsc.fetch_cached();
        // The devices' next deadline: an issue at or after it brings them up to date
        // (`set_time`), as every issue does under the interpreter. An access can move it.
        let dl = bus.mem.next_event().unwrap_or(u64::MAX);
        let mut r = Run { bi, si, entry, base, held, dl, i: 0, steps: 0, noacc: self.scheds[si].noacc, taken: false, rte: false, target: 0, io: false, ic: false, cut, last_now: 0, last_set: true, fetches: 0, insns0: cpu.insns, slot, slot_took: None };
        let ran = 'run: {
            #[cfg(jit)]
            if self.jit
                && !cut
                && slot.is_none()
                && let Some(ran) = self.run_compiled(&mut r, cpu, bus, pipe, q, n, link, hint, &memo, waited, link_left)
            {
                break 'run ran;
            }
            loop {
                self.stats.interpreted += 1;
                if let Some(ran) = self.one(&mut r, cpu, bus, pipe, q, n) {
                    break 'run ran;
                }
            }
        };
        if filled.is_some() {
            // The block's fetches were counted as hits, its first among them: that one
            // was the miss.
            bus.stats.ic_hits -= 1;
            self.filled = None;
        }
        if slot.is_some() {
            // And here its slot's.
            bus.stats.ic_hits -= 1;
        }
        ran
    }

    /// The block at `pc` is a delayed branch in its line's last word, whose slot is in the
    /// next line, which is not in the instruction cache ([`build`] has no slot to decode
    /// then): make the slot's fetch, which fills that line, as the interpreter makes it
    /// after the branch's issue ([`Pipeline::fetch`]: as early as the word could be
    /// reached from where the fetch started and as there was room, due when the slot could
    /// issue with nothing holding it), and find the block. Nothing else the branch does
    /// comes before that fetch (it makes no access and raises nothing). With when the
    /// slot's data was in, for the hold its issue takes ([`FastCore::one`]). `Err` with why
    /// the interpreter must run the step: not that, or a BT/S or BF/S that falls through
    /// (the next word is fetched all the same, its wait left to the next issue), RTE (its
    /// slot runs in another mode), a slot the interpreter raises an exception for, or one
    /// not in system RAM (1); the branch is a target that must wait for a fill going in
    /// longer than a state can say (4).
    fn slot_fill<P: PhysMem>(&mut self, cpu: &Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, pc: u32, q: &Quiet, hint: u32) -> Result<((usize, bool), u64), usize> {
        let at = pc.wrapping_add(2);
        if pc & 0x1F != 30 || !bus.ic_missing(at) || bus.bsc.fetched.is_some() || bus.bsc.hold != 0 || (q.watch_low && (low(pc) || low(pc.wrapping_add(2 * MAX_INS as u32)))) {
            return Err(1);
        }
        let Some(line) = bus.ic_line(pc) else { return Err(1) };
        let w = u16::from_le_bytes([line[30], line[31]]);
        let op = decode_cached(w);
        let goes = match op {
            Op::Bra { .. } | Op::Bsr { .. } | Op::Braf { .. } | Op::Bsrf { .. } | Op::Jmp { .. } | Op::Jsr { .. } | Op::Rts => true,
            Op::BtS { .. } => cpu.sr & sr::T != 0,
            Op::BfS { .. } => cpu.sr & sr::T == 0,
            _ => false,
        };
        // What the fill will read: system RAM, as the cache fills from it.
        let ram = bus.mem.ram_base();
        let p = at & 0x1FFF_FFFF;
        if !goes || ram.is_null() || p >> 26 != 3 {
            return Err(1);
        }
        if !self.fast_valid {
            self.sync_from(pipe);
        }
        if !self.target_wait(pipe, true) {
            return Err(4);
        }
        // The branch's issue from the state it is entered in, and when its slot is due
        // after it.
        let mode = ((cpu.fpscr & MODE) >> 19) as u8;
        let memo = &mut self.slot_due[(self.carry as usize * 31 + w as usize) % SLOT_DUE];
        if (memo.0, memo.1, memo.2) != (self.carry, w, mode) {
            let k = self.carries.all[self.carry as usize].clone();
            self.tp.set_carry_at(&k, CARRY_BASE, 0);
            self.tp.events = [0; 64];
            self.tp.take_static_held();
            let (acc, counted) = accesses(op);
            let off = self.tp.issue_static(w, op, cpu.fpscr & MODE, pc, acc, counted) - CARRY_BASE;
            *memo = (self.carry, w, mode, off as u32, self.tp.carry().fetch_due());
        }
        let issued = self.cyc + memo.3 as u64 + self.held;
        let due = issued + memo.4 as u64;
        // Where the fetch last started afresh: at the branch, if it is a target.
        let from = match self.carries.due[self.carry as usize] {
            Some(d) => ((self.cyc + d as u64 + self.held).saturating_sub(1), pc & !3),
            None => self.fetch_from,
        };
        let words = (at.wrapping_sub(from.1) / 4) as u64;
        let reach = from.0 + words.min(1 << 20);
        // The branch's issue is the newest of the fetch's history by then.
        let room = self.recent[self.recent_at + 1 - FETCH_QUEUE] + 1;
        // The bus at the branch's issue, as the interpreter has it there.
        bus.set_time(issued);
        // SAFETY: system RAM is 16 MB from `ram`, and the word is in it.
        let sw = unsafe { (ram.add((p & 0xFF_FFFF) as usize) as *const u16).read_unaligned() };
        let sop = decode_cached(sw);
        if sop.is_branch() || matches!(sop, Op::LoadSys { reg: Sys::Sr, .. } | Op::LoadSysInc { reg: Sys::Sr, .. }) {
            return Err(1);
        }
        bus.set_fetch(reach.max(room).min(due.saturating_sub(1)), due, false);
        bus.fetch(at);
        let data = bus.bsc.fetched.take().expect("a fill says when its data was in");
        let found = self.block_at(bus, pc, cpu.fpscr, hint).expect("the slot's line is in the cache now");
        debug_assert_eq!(self.blocks[found.0].ops.len(), 2);
        self.stats.slot_fills += 1;
        Ok((found, data))
    }

    /// How much later than its word is in the target state `carry` has pending reaches
    /// the issue, if it misses ([`super::timing::TARGET_LATE`]).
    pub(super) fn target_late(&self, carry: u32) -> u64 {
        if self.carries.all[carry as usize].target_late() { super::timing::TARGET_LATE } else { 0 }
    }

    /// A branch's target due while a line is going into the instruction cache is looked up
    /// again when the line is in ([`Pipeline::fetch`]): the state the block is entered in
    /// becomes the one with the target due then, and the wait is counted as one for the
    /// cache, not for the branch. False if that state cannot be written (the wait is too
    /// long for it): the interpreter's.
    fn target_wait(&mut self, pipe: &mut Pipeline, hit: bool) -> bool {
        if !self.fast_valid {
            self.sync_from(pipe);
        }
        let Some(d) = self.carries.due[self.carry as usize] else { return true };
        let due = self.cyc + d as u64 + self.held;
        let wait = super::timing::target_due(due, self.ifill_end, hit) - due;
        if wait == 0 {
            return true;
        }
        let Ok(later) = u8::try_from(d as u64 + wait) else { return false };
        self.last_wait = Some((later, wait as u8));
        // The state with the target due later: the same for the same state and wait, so
        // the last answers are kept (making and looking up the state itself was 2.5% of
        // the core's time in a game that misses its instruction cache often).
        let memo = &mut self.waited[(self.carry as usize * 31 + later as usize) % WAITED];
        if (memo.0, memo.1) != (self.carry, later) {
            let k = self.carries.all[self.carry as usize].with_target_due(later);
            *memo = (self.carry, later, self.carries.intern(k));
        }
        self.carry = memo.2;
        self.pipe_valid = false;
        pipe.events[mode::HOLD_IC] += wait;
        pipe.events[mode::WAIT_BRANCH] = pipe.events[mode::WAIT_BRANCH].wrapping_sub(wait);
        self.stats.waits += 1;
        true
    }

    /// The block's branch, issued at `now`, is taken, and the line the fetch has run on
    /// into behind it was not in the cache when the block was entered: it is filled, for
    /// nothing, as [`Pipeline`]'s `ahead` has it (the fetch from where it started and as
    /// there was room; nothing waits for the data, the next target for the cache).
    fn ahead_fill<P: PhysMem>(&mut self, r: &mut Run, bus: &mut CacheBus<P>, now: u64) {
        let Some(line) = self.blocks[r.bi].ahead else { return };
        if bus.ahead_hits(line) {
            return;
        }
        // The bus at the branch's issue, as the interpreter has it there.
        if !r.last_set {
            bus.set_time(now);
            r.last_set = true;
            r.dl = bus.mem.next_event().unwrap_or(u64::MAX);
        }
        let words = (line.wrapping_sub(self.fetch_from.1) / 4) as u64;
        let reach = self.fetch_from.0 + words.min(1 << 20);
        let b = &self.blocks[r.bi];
        let at = b.pc.wrapping_add(2 * b.br.expect("a block that branches") as u32);
        let room = if at & 0x1F >= 24 {
            self.recent[self.recent_at - FETCH_QUEUE] + 1
        } else {
            // As [`Pipeline`]'s `ahead`: room for the line's first instruction, and the
            // fetch there by the cycle after the branch.
            let m = (line.wrapping_sub(at) / 2) as usize;
            let room = if m <= FETCH_QUEUE {
                self.recent[self.recent_at - 1 - (FETCH_QUEUE - m)] + 1
            } else if b.delayed && m == FETCH_QUEUE + 1 {
                now + AHEAD_TURN
            } else {
                return;
            };
            if reach > now + AHEAD_TURN {
                return;
            }
            room
        };
        bus.set_fetch(reach.max(room), 0, false);
        if let Some(data) = bus.fetch_ahead(line) {
            self.ifill_end = data + super::bsc::FILL_REST;
            self.stats.cuts += 1;
        }
    }

    /// Whether block `bi` must not run from its schedule with SR `sr`: code in the first
    /// 64 KB of RAM while that is watched, or an RTE made with SR.BL clear (its schedule
    /// has it made in a handler). (Nothing in a block changes SR before its last
    /// instruction: LDC to SR ends one, an exception leaves it.)
    fn refused(&self, bi: usize, sr: u32, q: &Quiet) -> bool {
        let b = &self.blocks[bi];
        (q.watch_low && b.low) || (b.rte && sr & sr::BL == 0)
    }

    /// The block at `pc` has its first line missing from the instruction cache: make the
    /// fetch that fills it, as [`Pipeline::fetch`] times it and the interpreter makes it,
    /// and find the block. With it, the cycle the line's first data was in, for the hold
    /// the block's first issue takes. `Err` with why the interpreter must run the step:
    /// the line is not one the cache fills or the block could be in low memory (1), the
    /// target must wait for a fill still going in (4), or the fetch has been made and
    /// the block cannot run (6: the interpreter's step finds the line there, with the
    /// wait for it still to take).
    fn fill<P: PhysMem>(&mut self, bus: &mut CacheBus<P>, pipe: &mut Pipeline, pc: u32, fpscr: u32, sr: u32, q: &Quiet, hint: u32) -> Result<((usize, bool), u64), usize> {
        if !bus.ic_missing(pc) || bus.bsc.fetched.is_some() || (q.watch_low && (low(pc) || low(pc.wrapping_add(2 * MAX_INS as u32)))) {
            return Err(1);
        }
        if !self.fast_valid {
            self.sync_from(pipe);
        }
        if !self.target_wait(pipe, false) {
            return Err(4);
        }
        let (began, due, target) = match self.carries.due[self.carry as usize] {
            // A branch's target is fetched the cycle before it can issue.
            Some(d) => {
                let due = self.cyc + d as u64 + self.held;
                (due.saturating_sub(1), due, true)
            }
            // As early as the word could be reached from where the fetch started, and as
            // there was room: when the instruction five before this issued.
            None => {
                let due = self.cyc + self.carries.all[self.carry as usize].fetch_due() as u64 + self.held;
                let words = (pc.wrapping_sub(self.fetch_from.1) / 4) as u64;
                let reach = self.fetch_from.0 + words.min(1 << 20);
                let room = self.recent[self.recent_at - FETCH_QUEUE] + 1;
                (reach.max(room).min(due.saturating_sub(1)), due, false)
            }
        };
        bus.set_fetch(began, due, target);
        bus.fetch(pc);
        let data = bus.bsc.fetched.expect("a fill says when its data was in");
        match self.block_at(bus, pc, fpscr, hint) {
            Ok(found) if !self.refused(found.0, sr, q) => {
                bus.bsc.fetched = None;
                Ok((found, data))
            }
            _ => Err(6),
        }
    }

    /// Whether nothing can end the run inside the rest of `r`'s block, whatever its steps
    /// do apart from their bus holds (which only the interpreted steps make): no deadline
    /// or device event by its last issue, the step budget not reached, no stop pending.
    /// Generated code runs on only while this holds.
    #[inline]
    fn clear_ahead(&self, r: &Run, q: &Quiet, n: u64) -> bool {
        let s = &self.scheds[r.si];
        clear_ahead_at(r, q, n, s.last, s.len as u64)
    }

    /// Run instruction `r.i` of the block (with the step boundary before it): `None` to go
    /// on to the next, or how the block run ended (the state handed back, the block's way
    /// out taken).
    #[inline]
    fn one<P: PhysMem>(&mut self, r: &mut Run, cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, q: &mut Quiet, n: &mut u64) -> Option<Ran> {
        let i = r.i;
        let b = &self.blocks[r.bi];
        let at = b.pc.wrapping_add(2 * i as u32);
        let off = &self.scheds[r.si].off;
        if !r.taken {
            // A step boundary: what ends a quiet run is looked at here.
            if i > 0 {
                let now = r.base + off[i - 1] as u64 + r.held;
                let max = *n + r.steps >= q.max;
                let mut halt = max;
                if !halt && r.io {
                    if resume_io(cpu, bus, q, now) {
                        r.io = false;
                    } else {
                        halt = true;
                    }
                }
                if !halt && now >= q.until && !resume(cpu, bus, q, now) {
                    halt = true;
                }
                if halt || r.ic {
                    bus.stats.ic_hits += r.fetches;
                    if !r.last_set {
                        bus.set_time(r.last_now);
                    }
                    self.materialize_prefix(pipe, r.bi, r.entry, r.base, r.noacc, i, false, r.held);
                    cpu.pc = at;
                    *n += r.steps;
                    self.stats.stops[if max { 1 } else if r.io { 0 } else if halt { 2 } else { 3 }] += 1;
                    return Some(Ran::Ok { stop: halt });
                }
            }
            r.steps += 1;
        }
        let (w, op) = (b.words[i], b.ops[i]);
        if r.taken
            && let Some(data) = r.slot.take()
        {
            // The slot whose line was filled on the block's entry: an instruction-cache
            // miss holds everything, from the cycle after its word was in
            // (`Pipeline::issue`).
            debug_assert_eq!(i, 1);
            let late = (data + 1).saturating_sub(r.base + off[i] as u64 + r.held);
            r.slot_took = Some((data, late, self.fetch_from, self.ifill_end));
            r.held += late;
            self.ifill_end = data + super::bsc::FILL_REST;
            self.fetch_from = (data, at & !3);
        }
        let now = r.base + off[i] as u64 + r.held;
        if r.taken && r.rte {
            cpu.set_sr(cpu.ssr);
        }
        cpu.insns += 1;
        r.fetches += 1;
        let mut t = FastTimer {
            real: &mut *pipe,
            tp: &mut self.tp,
            b,
            entry: &self.carries.all[r.entry as usize],
            base: r.base,
            held: r.held,
            now,
            idx: i,
            taken: r.taken,
            noacc: r.noacc,
            xmask: self.scheds[r.si].xmask,
            time_set: false,
            replay_done: false,
            made_access: false,
            made_p4: false,
            made_array: false,
            extra_hold: 0,
            stop: false,
        };
        if now >= r.dl {
            // A device's event is due by this issue: it runs now, as under the interpreter.
            bus.set_time(now);
            t.time_set = true;
        }
        let res = cpu.exec(&mut Timed { bus: &mut *bus, clk: &mut t }, op, at);
        let (time_set, made_access, made_p4, extra, t_stop) = (t.time_set, t.made_access, t.made_p4, t.extra_hold, t.stop);
        let made_array = t.made_array;
        if time_set {
            r.dl = bus.mem.next_event().unwrap_or(u64::MAX);
        }
        let flow = match res {
            Ok(f) => f,
            Err(mut e) => {
                // As the interpreter: the slot's own codes, the branch's address saved.
                if r.taken {
                    e.code = match e.code {
                        expevt::ILLEGAL => expevt::SLOT_ILLEGAL,
                        expevt::FPU_DISABLED => expevt::SLOT_FPU_DISABLED,
                        c => c,
                    };
                }
                let step_pc = if r.taken { at.wrapping_sub(2) } else { at };
                let counted_i = b.counted >> i & 1 != 0;
                let noacc = if made_p4 && !made_access { r.noacc | 1 << i } else { r.noacc };
                bus.stats.ic_hits += r.fetches;
                let mut held = r.held + extra;
                if i == 0
                    && let Some((of, data, late, from, ifill_end)) = self.filled
                    && of == (r.bi, r.base)
                {
                    // The fill made for this instruction: the pipeline takes its wait
                    // below, from the state before it.
                    held -= late;
                    (self.fetch_from, self.ifill_end) = (from, ifill_end);
                    bus.bsc.fetched = Some(data);
                }
                if let Some((data, late, from, ifill_end)) = r.slot_took {
                    // As for the block's first line: the slot's fill, its wait taken below.
                    held -= late;
                    (self.fetch_from, self.ifill_end) = (from, ifill_end);
                    bus.bsc.fetched = Some(data);
                }
                self.materialize_prefix(pipe, r.bi, r.entry, r.base, noacc, i, r.taken, held);
                // The interpreter's timing of the instruction, with the holds its accesses
                // made before it raised left for the handler's first issue.
                let hold = std::mem::take(&mut bus.bsc.hold);
                pipe.fetch(bus, at);
                pipe.issue(cpu, bus, w, op, at);
                bus.bsc.hold += hold;
                if made_access {
                    // It reached for memory before it raised (as `Timer::access` notes it).
                    pipe.access_made(counted_i);
                }
                pipe.exception(e.code);
                let resets = cpu.manual_resets;
                if let (expevt::ADDR_ERR_READ | expevt::ADDR_ERR_WRITE, Some(tea)) = (e.code, e.tea) {
                    bus.fault_page(tea);
                }
                cpu.raise(e, step_pc, step_pc);
                *n += r.steps;
                self.stats.faults += 1;
                return Some(if cpu.manual_resets != resets { Ran::Reset(step_pc) } else { Ran::Ok { stop: false } });
            }
        };
        let (acc, fall, skip) = (b.acc >> i & 1 != 0, b.fall_len(), b.skip.is_some());
        let hold = extra + bus.take_hold() as u64;
        r.held += hold;
        (r.last_now, r.last_set) = (now, time_set);
        if made_array {
            r.ic = true;
        }
        if made_array && bus.array_made() {
            // An access to a TLB or cache array is fast or slow by how it issued
            // (`Pipeline::issue`): second in its cycle, with the other half of its word
            // or not, the schedule says here; first, what issues next says. The run ends
            // here, and what follows is the interpreter's until the access is classed
            // and a slow one's window is over (`run_block`).
            let off = &self.scheds[r.si].off;
            // (The block's first issues second when it shares the cycle the block was
            // entered in with the instruction before it.)
            let entry = &self.carries.all[r.entry as usize];
            let second = if i > 0 { !r.taken && off[i - 1] == off[i] } else { off[0] == 0 && entry.open() };
            if second {
                bus.array_class(at.wrapping_sub(2) & !3 == at & !3);
            } else {
                pipe.array_first(at);
            }
        }
        if made_p4 && hold > 0 && near_branch(b, i) {
            // A branch within `EARLY_WINDOW` after an access to one of the CPU's own
            // registers that held fetches its target early (`Pipeline::fetch`): those instructions (here, or the next block's) and
            // the target are the interpreter's ([`Pipeline::early_pending`]). The run
            // stops (as below; no chain of generated code goes past it).
            // (The machine's pipeline has it at once, whatever ends the run.)
            r.ic = true;
            self.held_early = true;
            pipe.held_by_access();
        }
        self.push_recent(now);
        // The pipeline counts no operand access to the CPU's own registers: an
        // instruction that made one where the schedule has an access, or the other way
        // round, has the rest of the block timed anew, and the block is entered so next.
        let bit = 1u64 << i;
        if (made_p4 && !made_access) != (r.noacc & bit != 0) {
            r.noacc ^= bit;
            let bi = r.bi;
            let p4 = &mut self.blocks[bi].p4;
            if (*p4 ^ r.noacc) & bit != 0 {
                *p4 ^= bit;
                self.blocks[bi].memo = [Memo::NONE; 2];
            }
            r.si = self.sched(bi, r.entry, r.noacc);
            self.stats.retimed += 1;
        }
        r.ic |= t_stop;
        r.io |= acc && bus.mem.io_writes() != q.io;
        let way = if r.taken {
            cpu.pc = r.target;
            1
        } else {
            match flow.redirect() {
                None => {
                    if i + 1 != fall {
                        r.i += 1;
                        return None;
                    }
                    cpu.pc = at.wrapping_add(2);
                    0
                }
                Some((tgt, false, _)) => {
                    if skip {
                        // The instruction a BT or BF skips is fetched all the same.
                        bus.fetch(at.wrapping_add(2));
                    }
                    self.ahead_fill(r, bus, now);
                    cpu.pc = tgt;
                    1
                }
                Some((tgt, true, is_rte)) => {
                    self.ahead_fill(r, bus, now);
                    (r.taken, r.target, r.rte) = (true, tgt, is_rte);
                    r.i += 1;
                    return None;
                }
            }
        };
        Some(self.finish(r, way, bus, pipe, n))
    }

    /// The block run `r` leaves by way `way` (the PC already set): the pipeline as its
    /// schedule leaves it, the counts, the bus's time.
    fn finish<P: PhysMem>(&mut self, r: &Run, way: usize, bus: &mut CacheBus<P>, pipe: &mut Pipeline, n: &mut u64) -> Ran {
        let wy = self.scheds[r.si].ways[way].as_ref().expect("a way out the schedule has");
        self.cyc = r.base + wy.cyc;
        self.carry = wy.carry;
        self.held = r.held;
        for &(m, d) in &wy.events {
            pipe.events[m as usize] = pipe.events[m as usize].wrapping_add(d);
        }
        bus.stats.ic_hits += r.fetches;
        if !r.last_set {
            bus.set_time(r.last_now);
        }
        *n += r.steps;
        self.stats.blocks += 1;
        self.stats.instructions += r.fetches;
        (self.fast_valid, self.pipe_valid) = (true, false);
        Ran::Ok { stop: false }
    }

    /// Before instruction `i` runs as a helper: the last issue cycle is the one before it
    /// (the generated code counted and pushed the instructions before it inline).
    #[cfg(jit)]
    fn set_last(&self, r: &mut Run, i: usize) {
        if i > 0 {
            r.last_now = r.base + self.scheds[r.si].off[i - 1] as u64 + r.held;
            r.last_set = false;
        }
    }

    /// The fetch history's next slot, as generated code holds it.
    #[cfg(jit)]
    fn ring_ptr(&mut self) -> *mut u64 {
        // SAFETY: recent_at is at most HIST.
        unsafe { self.recent.as_mut_ptr().add(self.recent_at) }
    }

    /// The fetch history's next slot, from generated code's pointer to it.
    #[cfg(jit)]
    fn ring_from(&mut self, p: *mut u64) {
        self.recent_at = (p as usize - self.recent.as_ptr() as usize) / 8;
        debug_assert!((8..=HIST).contains(&self.recent_at));
    }

    /// Generate schedule `si`'s function (once: it is `tried` from then on), and note its
    /// code with the schedule and the block's memo of it.
    #[cfg(jit)]
    fn compile_sched<P: PhysMem>(&mut self, bus: &CacheBus<P>, pipe: &mut Pipeline, si: usize) -> Option<jit::Compiled> {
        let bi = self.scheds[si].bi as usize;
        self.scheds[si].tried = true;
        self.stats.uncompiled[2] += 1;
        if !jit::worth(&self.blocks[bi]) {
            return None;
        }
        if self.code.is_none() {
            self.code = jit::Code::new::<P>();
        }
        // Ways that count several events count them as a set, in this pipeline's
        // table (the code then runs with no other: `run_compiled`).
        if self.ev == (0, 0) || self.ev == (pipe.ev.token(), pipe.ev.len()) {
            for w in self.scheds[si].ways.iter_mut().flatten() {
                if w.events.len() > 1 && w.set.is_none() {
                    w.set = pipe.ev.intern(&w.events);
                }
            }
            self.ev = (pipe.ev.token(), pipe.ev.len());
        }
        // The line the taken branch's fetch runs on into, if the cache is looked at
        // for it: its place in `ic_ident` and its key.
        let ahead = self.blocks[bi].ahead.and_then(|a| bus.ahead_slot(a).map(|s| (2 * s + 1, CacheBus::<P>::key_of(a))));
        // The places in `ic_ident` of the block's lines, as its checks have them
        // ([`Checks::of`]), and when the schedule's entry state has a target due.
        let lines: Vec<usize> = self.blocks[bi].lines.iter().map(|l| 2 * bus.ic_slot(l.0)).collect();
        let due = self.carries.due[self.scheds[si].entry as usize];
        let code = self.code.as_mut()?;
        (code.events, code.hits) = (self.counting, self.hits);
        let f = jit::compile::<P>(code, &self.blocks[bi], &self.scheds[si], si, &lines, due, ahead, jit::helper::<P> as *const () as usize, &mut self.sites)?;
        self.stats.uncompiled[2] -= 1;
        self.scheds[si].code = Some(f);
        for m in &mut self.blocks[bi].memo {
            if m.si == si as u32 {
                m.code = Some(f);
            }
        }
        self.stats.compiled += 1;
        Some(f)
    }

    /// Run `r`'s block in its generated code (compiled for its schedule on its second run),
    /// if nothing can end the run inside it, first linking the way out `link` of the block
    /// before into it. `None` to go on in the block interpreter from `r.i`; otherwise how
    /// the block run (or the chain of them) ended.
    #[cfg(jit)]
    #[allow(clippy::too_many_arguments)]
    fn run_compiled<P: PhysMem>(&mut self, r: &mut Run, cpu: &mut Cpu, bus: &mut CacheBus<P>, pipe: &mut Pipeline, q: &mut Quiet, n: &mut u64, link: Option<u32>, hint: u32, memo: &Memo, waited: Option<(u32, u8, u8)>, link_left: Option<u32>) -> Option<Ran> {
        // Generated code takes the FPU as enabled (its inline FPU instructions make no
        // check); SR cannot change inside it.
        // And its chains' checks are of the instruction cache as the core last knew it
        // all (a fill made on the way here can have numbered its contents anew).
        if cpu.sr & sr::FD != 0 || bus.ic_epoch != self.epoch {
            self.stats.uncompiled[0] += 1;
            return None;
        }
        // The code counts events only while a counter runs: when one starts or the last
        // stops, it is all given up (a helper that made that write left it: `jit::helper`).
        // So with the operand cache's mode its hit path is made for.
        if self.wants_events(pipe) != self.counting || Hits::of(bus) != self.hits {
            (self.counting, self.hits) = (self.wants_events(pipe), Hits::of(bus));
            self.drop_code();
            // (The entry's note had the old code: this one is the interpreter's.)
            self.stats.uncompiled[0] += 1;
            return None;
        }
        let (bi, si) = (r.bi, r.si);
        // (The block's note of the schedule has its code, once it has any.)
        let f = match memo.code.or_else(|| {
            self.scheds[si].runs = self.scheds[si].runs.saturating_add(1);
            self.scheds[si].code
        }) {
            Some(f) => f,
            None => {
                if self.scheds[si].tried || self.scheds[si].runs < 2 {
                    self.stats.uncompiled[if self.scheds[si].tried { 2 } else { 1 }] += 1;
                    return None;
                }
                self.compile_sched(bus, pipe, si)?
            }
        };
        if !clear_ahead_at(r, q, *n, memo.last, memo.len as u64) {
            self.stats.uncompiled[3] += 1;
            return None;
        }
        if self.ev.1 != 0 && (pipe.ev.token() != self.ev.0 || pipe.ev.len() < self.ev.1) {
            // Not the pipeline whose table the code's sets of events are in.
            self.stats.uncompiled[0] += 1;
            return None;
        }
        // A way out into this block that leaves it in state `left`, where it waited for a
        // fill: the code of that state, generated once the way has come here so twice, takes
        // the chain (its entry finds the wait and goes on by the chain for it, below).
        if let (Some(id), Some((left, _, _))) = (link_left, waited)
            && self.chain
            && !(q.watch_low && self.blocks[bi].low)
        {
            // (Looked up or made without touching the block's memo, which this entry's
            // state keeps.)
            let lsi = match self.sched_of.get(&(bi as u32, left, 0)) {
                Some(&s) => s as usize,
                None => {
                    let mut s = make_sched(&mut self.tp, &mut self.carries, &self.blocks[bi], left, 0);
                    s.bi = bi as u32;
                    self.stats.schedules += 1;
                    self.stats.states = self.carries.all.len() as u64;
                    self.scheds.push(s);
                    self.sched_of.insert((bi as u32, left, 0), (self.scheds.len() - 1) as u32);
                    self.scheds.len() - 1
                }
            };
            let from = match self.scheds[lsi].code {
                Some(c) => Some(c),
                None => {
                    self.scheds[lsi].runs = self.scheds[lsi].runs.saturating_add(1);
                    if self.scheds[lsi].runs >= 2 && !self.scheds[lsi].tried { self.compile_sched(bus, pipe, lsi) } else { None }
                }
            };
            if let Some(from) = from {
                let b = &self.blocks[bi];
                let t = jit::Target { checks: b.checks.iter().collect(), bi, pc: b.pc, mode: b.fpscr, code: from };
                let site = &mut self.sites[id as usize];
                debug_assert_eq!(site.carry, left);
                if jit::link(self.code.as_mut().expect("code"), site, &t, false, &mut self.ind) {
                    self.low_links |= self.blocks[bi].low;
                    self.stats.links += 1;
                } else {
                    self.stats.link_fails += 1;
                }
            }
        }
        if let Some((left, later, wait)) = waited
            && self.chain
            && !(q.watch_low && self.blocks[bi].low)
            && let Some(&from) = self.sched_of.get(&(bi as u32, left, 0))
            && let Some(from) = self.scheds[from as usize].code
        {
            self.low_links |= self.blocks[bi].low;
            if jit::link_wait::<P>(self.code.as_mut().expect("code"), &from, later, wait, &f, memo.last, self.blocks[bi].pc) {
                self.stats.wait_links += 1;
            }
            self.stats.code_used = self.code.as_ref().map_or(0, |c| c.used() as u64);
        }
        if let Some(id) = link
            && self.chain
            && !(q.watch_low && self.blocks[bi].low)
        {
            self.low_links |= self.blocks[bi].low;
            // The block before left by way `id` into this block, in this state: chain them.
            // A chain it already has to here whose checks failed is good again once the
            // block has been found to hold, unless the block was decoded again since: then
            // the chain is made anew.
            let (id, failed) = (id & !jit::FAILED, id & jit::FAILED != 0);
            let b = &self.blocks[bi];
            // (A chain whose checks failed says which block it leads to: `hint`.)
            if !failed || hint as usize != bi + 1 {
                let t = jit::Target { checks: b.checks.iter().collect(), bi, pc: b.pc, mode: b.fpscr, code: f };
                let site = &mut self.sites[id as usize];
                debug_assert_eq!(site.carry, r.entry);
                debug_assert_eq!(self.scheds[memo.si as usize].entry, r.entry);
                if jit::link(self.code.as_mut().expect("code"), site, &t, failed, &mut self.ind) {
                    self.stats.links += 1;
                } else {
                    self.stats.link_fails += 1;
                }
                self.stats.code_used = self.code.as_ref().map_or(0, |c| c.used() as u64);
            }
        }
        self.stats.compiled_runs += 1;
        if self.recent_at > HIST_LIMIT {
            self.compact_recent();
        }
        // The history's pointers, all from one borrow of it.
        let hist_base = self.recent.as_mut_ptr();
        // SAFETY: both within the buffer (recent_at <= HIST_LIMIT here).
        let (ring, hist_limit) = unsafe { (hist_base.add(self.recent_at), hist_base.add(HIST_LIMIT) as *const u64) };
        let deadline = if self.chain { jit::chain_deadline(q.until.min(r.dl), r.base + r.held, q.max.saturating_sub(*n)) } else { 0 };
        let mut ctx = jit::Ctx {
            core: self,
            cpu: &mut *cpu,
            bus: &mut *bus,
            pipe: &mut *pipe,
            q: &mut *q,
            n: &mut *n,
            run: *r,
            ran: None,
            ring,
            oc: bus.oc.as_mut_ptr(),
            evc: pipe.ev.counts_ptr(),
            settle: bus.bsc.settle_ptr(),
            hit_ok: jit::load_mode(bus.ccr()) as u64,
            ram: bus.mem.ram_base(),
            ind: self.ind.as_ptr(),
            oc_hit: if jit::load_mode(bus.ccr()) { bus.oc.as_ptr() } else { jit::NO_LINES.as_ptr() },
            oc_store: if jit::hit_mode(bus.ccr()) { bus.oc.as_ptr() } else { jit::NO_LINES.as_ptr() },
            // SAFETY: the bus's own field.
            settle_at: bus.bsc.hit_free_from(),
            sq: bus.sq.as_mut_ptr() as *mut u8,
            sq_done: bus.bsc.sq_done_ptr(),
            link: jit::NO_LINK,
            deadline,
            room: q.max.saturating_sub(*n),
            ident: bus.ic_ident.as_ptr() as *const u32,
            hist_limit,
            hist_base,
            bail: 0,
            ora_ok: jit::ora_mode(bus.ccr()) as u64,
            store_hit: jit::STORE_HIT,
            pend: 0,
            val: 0,
            link_to: 0,
            hits: self.hits,
        };
        // SAFETY: the function was generated for this block's schedule, with `helper::<P>`,
        // and chains only into functions generated the same way; the context holds the only
        // live access to the machine while they run.
        let st = unsafe { (f.entry)(&mut *cpu, &mut ctx as *mut jit::Ctx<P> as *mut std::ffi::c_void, f.body) };
        *r = ctx.run;
        // (The chains count no steps against the quiet run's: `jit::chain_deadline`.)
        assert!(*n <= q.max, "chains ran {} steps of {}", *n, q.max);
        let (ring, ran, link, link_to) = (ctx.ring, ctx.ran, ctx.link, ctx.link_to);
        self.ring_from(ring);
        match st {
            jit::OVER => ran,
            jit::INTERPRET => {
                self.stats.handed_back += 1;
                None
            }
            _ => {
                // The way out wrote the state; the bus's time is set once, at the last issue.
                self.stats.blocks += 1;
                if link != jit::NO_LINK {
                    self.pending = Some(link);
                    self.hint = if link & jit::FAILED != 0 { link_to } else { 0 };
                }
                if !r.last_set {
                    bus.set_time(r.last_now);
                }
                Some(Ran::Ok { stop: false })
            }
        }
    }
}

/// A quick hash for the tables (FxHash's multiply and rotate).
#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);
impl std::hash::Hasher for FxHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, b: &[u8]) {
        for c in b.chunks(8) {
            let mut w = [0u8; 8];
            w[..c.len()].copy_from_slice(c);
            self.write_u64(u64::from_le_bytes(w));
        }
    }
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64)
    }
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64)
    }
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64)
    }
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}
type Fx = std::hash::BuildHasherDefault<FxHasher>;
