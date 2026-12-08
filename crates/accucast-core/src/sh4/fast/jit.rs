//! Generated x86-64 code for blocks. Each block is
//! generated once per schedule it runs from ([`super::Sched`]): the issue cycles, the
//! RTE-wait mask and each way out's cycles, state and events are constants of that
//! schedule, so the entry state is the function's own. A function does its block's
//! instructions and leaves by one of the ways. Inline: the integer instructions on the
//! general and plain system registers and T, the FPU's register moves, the branches and
//! their slots, and the loads and stores of the common forms with the operand cache's hit
//! (or a store queue's store) inline. FPU arithmetic calls its fast path straight. Anything
//! else is a call to [`helper`], which runs the instruction as the block interpreter does
//! ([`FastCore::one`]): same timer, same bus, same exceptions.
//!
//! The fetch history is a buffer `r13` points into: each instruction's issue cycle is
//! written at a fixed offset from it and `r13` moves once per block, or before a helper.
//! The step, fetch and instruction counts are constants of each way out; a helper is
//! given them for the instructions before it. The clock of the block's entry plus the holds
//! so far is in `r14`, reloaded after a helper (it may have held the bus). The last issue
//! cycle is left for the bus's time, set once when the run returns to Rust.
//!
//! A way out writes the state the block interpreter's `finish` writes (the pipeline's
//! cycle, state and holds, the events, the counts, the PC) and then jumps to its link: a
//! stub that returns, until the dispatcher has seen which block runs next and generated
//! a thunk ([`link`]) that checks at run time what the dispatcher would and goes straight
//! into that block's body. A way out to a register's target first compares the PC with up
//! to four targets linked so far.
//!
//! The function runs only while nothing can end the run inside the block
//! ([`FastCore::clear_ahead`]), and a chain goes on only into a block whose last issue is
//! before the deadline; a helper call asks again, and when the answer is no, the rest of
//! the block goes back to the block interpreter ([`INTERPRET`]).
//!
//! Registers: `rbx` the `Cpu`, `r12` the context ([`Ctx`]), `r13` the fetch history's next
//! record, `r14` the clock (the run's base plus its holds); `rax`, `rcx`, `rdx`, `rsi`,
//! `rdi` scratch. Every function and thunk has the same frame and leaves by the one
//! epilogue at the start of the code buffer.

use super::super::bsc::Bsc;
use super::super::cache::{Line, Stats, ccr};
use super::*;
use std::ffi::c_void;
use std::mem::offset_of;

/// What a helper call returns (the rest of the function runs on).
pub(super) const GO_ON: u32 = 0;
/// The block run is over (`Ctx::ran`).
pub(super) const OVER: u32 = 1;
/// The rest of the block is the block interpreter's, from `Run::i`.
pub(super) const INTERPRET: u32 = 2;
/// The block was left by one of its ways: the state is written.
pub(super) const EXIT: u32 = 3;

/// What generated code and its helper work on.
#[repr(C)]
pub(super) struct Ctx<P: PhysMem> {
    // What generated code reads most comes first, within a byte's displacement of r12.
    /// Where the inline hit path looks for its line: the operand cache's lines in the mode
    /// it handles, else lines that nothing hits ([`NO_LINES`]). And the cycle from which a
    /// hit issued waits for nothing ([`Bsc::hit_free_from`]), as it is after each call into
    /// Rust (nothing else moves it).
    pub oc_hit: *const Line,
    pub settle_at: u64,
    /// [`CacheBus::ic_ident`], as one row of numbers: what each instruction-cache line
    /// holds.
    pub ident: *const u32,
    /// A chain goes on into a block only if its last issue is before `deadline` (the
    /// devices' next event and the quiet run's end, or sooner if the quiet run's steps
    /// might run out first: [`chain_deadline`]; 0: no chaining). `room` is what was left
    /// of the steps when they were last counted ([`Asm::flush_hits`]).
    pub deadline: u64,
    pub room: u64,
    /// Where the fetch history must be moved back to its start before more is added
    /// ([`super::HIST_LIMIT`]); chains stop there.
    pub hist_limit: *const u64,
    /// What a store that hits adds to r15: [`STORE_HIT`].
    pub store_hit: u64,
    /// The counts of the pipeline's sets of events ([`super::super::timing::EventSets`]).
    pub evc: *mut u64,
    pub pipe: *mut Pipeline,
    pub core: *mut FastCore,
    /// Set by [`hit_wait`] when the wait it took leaves the rest of the block to the
    /// interpreter: the generated code finishes its instruction and hands over.
    pub bail: u64,
    /// The fetch history's next slot.
    pub ring: *mut u64,
    /// For the inline hit path: the operand cache's lines, the bus's settle cycle, whether
    /// the cache is in the mode the hit path handles (1) or not (0).
    pub oc: *mut Line,
    pub hit_ok: u64,
    /// For stores to the store queues: their data, and when each one's last flush is over.
    pub sq: *mut u8,
    pub sq_done: *const u64,
    pub cpu: *mut Cpu,
    pub bus: *mut CacheBus<P>,
    pub q: *mut Quiet,
    pub n: *mut u64,
    pub ran: Option<Ran>,
    pub settle: *const u64,
    /// A way out whose chain is not linked yet and was taken ([`NO_LINK`]: none).
    pub link: u32,
    pub hist_base: *mut u64,
    /// Whether the operand cache is in RAM mode as the inline paths for it handle it
    /// ([`ora_mode`]): 1 or 0.
    pub ora_ok: u64,
    /// For [`mem_slow`]: a store's data going in, a load's coming out.
    pub val: u64,
    /// With `link` when it says a chain's checks failed: the block the chain leads to (its
    /// number plus one).
    pub link_to: u32,
    /// For [`hit_wait`] and [`pref_slow`]: the counts in rbp ([`way_counts`]) as they are
    /// called, which they leave there (they need the steps and instructions among them).
    pub pend: u64,
    pub run: Run,
    /// System RAM in the host's memory ([`PhysMem::ram_base`]): where an access the hit
    /// path does not take asks the host for its line before going into Rust.
    pub ram: *const u8,
    /// The table of indirect ways' targets ([`Ind`]).
    pub ind: *const Ind,
}

/// Lines that no address hits: what the inline hit path is given to look in while the
/// cache is not in the mode it handles.
pub(super) static NO_LINES: [Line; 512] = [Line::NONE; 512];

/// Generated code counts operand-cache hits in r15, all of them in its low half and the
/// stores among them in its high half ([`Asm::flush_hits`]): a store's count.
pub(super) const STORE_HIT: u64 = 1 << 32 | 1;

/// [`Ctx::link`] when no unlinked way out was taken.
pub(super) const NO_LINK: u32 = u32::MAX;
/// In [`Ctx::link`] with a link's number: the way out is linked, and its chain's checks
/// failed. If the block it leads to has been decoded again since, it is linked anew.
pub(super) const FAILED: u32 = 1 << 31;


/// Instruction `i` of the block, run as the block interpreter runs it.
pub(super) extern "C" fn helper<P: PhysMem>(ctx: *mut Ctx<P>, i: u32, si: u32) -> u32 {
    let r = helper_step::<P>(ctx, i, si);
    // SAFETY: as in `helper_step`; the pointer is to the bus's own field.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}

#[inline(always)]
fn helper_step<P: PhysMem>(ctx: *mut Ctx<P>, i: u32, si: u32) -> u32 {
    // SAFETY: `FastCore::run_compiled` made these pointers from the live references it was
    // given and uses none of them while the generated code runs.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, pipe, q, n) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.pipe, &mut *c.q, &mut *c.n) };
    core.ring_from(c.ring);
    c.run.is(core, si);
    c.run.i = i as usize;
    core.set_last(&mut c.run, i as usize);
    // The counts generated code leaves to the way out: every instruction before `i` has
    // run, each a step and a fetch (a helper never runs a branch or its slot).
    (c.run.steps, c.run.fetches) = (i as u64, i as u64);
    cpu.insns = c.run.insns0 + i as u64;
    core.stats.helped += 1;
    let sid = c.run.si;
    let ran = core.one(&mut c.run, cpu, bus, pipe, q, n);
    c.ring = core.ring_ptr();
    if let Some(ran) = ran {
        c.ran = Some(ran);
        return OVER;
    }
    // Timed anew (the step took another schedule): not the code's any more. Or a counter
    // started or stopped: the code counts events by whether one runs.
    if c.run.si != sid || core.wants_events(pipe) != core.counting {
        return INTERPRET;
    }
    // The step wrote outside memory: what the step boundary after it does about that
    // ([`FastCore::one`]) is done here, at the same clock with nothing between, so that
    // the generated code can go on if the run does.
    if c.run.io && *n + c.run.steps < q.max {
        let now = c.run.base + core.scheds[c.run.si].off[i as usize] as u64 + c.run.held;
        if resume_io(cpu, bus, q, now) {
            c.run.io = false;
        }
    }
    // The step may have moved the devices' next event or the run's end.
    if c.deadline != 0 {
        // (The counts in registers were counted out before the call.)
        c.deadline = c.chain_deadline(q, 0);
    }
    // (And the chains ahead check the instruction cache as the core last knew it all.)
    if core.clear_ahead(&c.run, q, *n) && bus.ic_epoch == core.epoch { GO_ON } else { INTERPRET }
}

/// A load or store by instruction `i` at `a` that hits the operand cache while a fill has
/// not settled, where [`Bsc::hit`](super::super::bsc::Bsc::hit) may make it wait: the bus's
/// part of the instruction and the run's account of it, as [`FastCore::one`] makes them
/// through [`FastTimer::access`] and the cache's slow path. The data's move, the hit's
/// count and the history record stay with the generated code (the record at the issue
/// cycle, the clock with the wait after it). Null, with the bus as it was but for its
/// time, when the block's last instruction (`last`) would have to wait: the way out takes
/// the bus's time from the clock, which the wait would move past the issue, so that is the
/// helper's.
pub(super) extern "C" fn hit_wait<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> *mut Line {
    let r = hit_wait_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}

#[inline(always)]
fn hit_wait_step<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> *mut Line {
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, q, n) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.q, &mut *c.n) };
    let (i, len, last, store) = site_of(what);
    let line = (a >> 5 & 0x1FF) as usize;
    let hit = bus.oc[line].valid && bus.oc[line].tag == (a >> 10) & 0x7_FFFF;
    // A miss always waits, so the last instruction's is the helper's, unless the way out
    // after it can be one that has the bus told already ([`TAIL`]); so is one that reaches
    // outside system RAM (a line of something else, or a victim written back to it).
    let helped = last != 0 && what & TAIL == 0;
    if !hit && (helped || !bus.ram_miss(line, a)) {
        return std::ptr::null_mut();
    }
    let now = c.run.base + off as u64 + c.run.held;
    bus.set_time(now);
    let before = helped.then(|| bus.bsc.clone());
    if hit {
        bus.bsc.hit(a & 0x1FFF_FFE0, (a >> 2) & 7);
    } else {
        bus.miss_fill(line, a, store != 0);
        // Generated code counts the access as a hit when it moves the data: not one.
        bus.stats.oc_hits = bus.stats.oc_hits.wrapping_sub(1);
        if store != 0 {
            bus.stats.oc_store_hits = bus.stats.oc_store_hits.wrapping_sub(1);
        }
    }
    let hold = bus.take_hold() as u64;
    if let Some(before) = before
        && hold != 0
    {
        bus.bsc = before;
        return std::ptr::null_mut();
    }
    c.run.held += hold;
    (c.run.last_now, c.run.last_set) = (now, true);
    c.run.dl = bus.mem.next_event().unwrap_or(u64::MAX);
    // The counts as after a helper's step.
    (c.run.steps, c.run.fetches) = (i as u64 + 1, i as u64 + 1);
    // (With the ways' counts still in rbp: their instructions and steps.)
    let (instrs, steps) = pending(c.pend);
    cpu.insns = c.run.insns0 + instrs + i as u64 + 1;
    if c.deadline != 0 {
        c.deadline = c.chain_deadline(q, pending(c.pend).1);
    }
    if last == 0 && !clear_ahead_at(&c.run, q, *n + steps, end, len) {
        c.run.is(core, si);
        c.run.i = i as usize + 1;
        c.bail = 1;
    }
    &mut bus.oc[line]
}

/// A chain's way in to schedule `si`'s function found a line of the block not as its
/// checks want it (`stub`: the stub of the way out that led there, which starts with the
/// way's number). If that is because the block's first line is not in the cache at all,
/// and the dispatcher would do nothing but fill it and run the block in this same state
/// (no target that waits for a fill going in, no deadline reached, nothing left over on
/// the bus), the fill is made here as [`FastCore::fill`] and `run_block` make it, and
/// the chain goes on: the body's address. 0 otherwise, with nothing done, or with the
/// fill made and noted in [`FastCore::prefilled`] if only what came after it stands in
/// the way (the cache's contents numbered anew, other code in the line, the deadline):
/// the dispatcher takes it from there.
///
/// The schedule's facts come from the function's own code (constants there: its record,
/// a line of the host's cache that a chain into a missing line would otherwise miss
/// each time): `si_entry` the schedule's number and from bit 32 its entry state,
/// `pc_bi` the block's address and from bit 32 its number, `first_last` the first and
/// (from bit 32) the last issue's offset, `body` where the function's body is.
pub(super) extern "C" fn fill_direct<P: PhysMem>(ctx: *mut Ctx<P>, si_entry: u64, stub: usize, pc_bi: u64, first_last: u64, body: usize) -> usize {
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, q) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.q) };
    let (bi, entry, first, last, pc) = ((pc_bi >> 32) as usize, (si_entry >> 32) as u32, first_last as u32, (first_last >> 32) as u32, pc_bi as u32);
    debug_assert!({
        let s = &core.scheds[si_entry as u32 as usize];
        (s.bi as usize, s.entry, s.first, s.last, s.pc, s.code.map(|f| f.body)) == (bi, entry, first, last, pc, Some(body))
    });
    // What a fill reads is spread over the host's memory, most of it not looked at since
    // the block last missed: asked for together here, the misses run side by side
    // instead of each after the one before.
    bus.ic_prefetch(pc);
    super::super::cache::prefetch(&core.blocks[bi]);
    // SAFETY: a stub's first instruction is `mov eax, the way's number | FAILED`.
    let id = unsafe { ((stub + 1) as *const u32).read_unaligned() } & !FAILED;
    super::super::cache::prefetch(core.sites.as_ptr().wrapping_add(id as usize));
    c.link_to = bi as u32 + 1;
    // The clock as the way out left it: what the dispatcher's is when it looks.
    let now = c.run.base + c.run.held;
    if c.deadline == 0 || now >= c.deadline || q.watch_low || bus.bsc.fetched.is_some() || !bus.ic_missing(pc) {
        return 0;
    }
    let mut due = core.carries.due[entry as usize];
    // A target due while the fill before is still going in waits for it, as
    // [`FastCore::target_wait`] has it: the block is then entered in the state with the
    // target due later, whose code (if it has any) the chain goes on in.
    let (mut first, mut last, mut body, mut waited) = (first, last, body, None);
    if let Some(d) = due
        && now + (d as u64) < core.ifill_end + 3
    {
        let wait = core.ifill_end + 4 - (now + d as u64);
        let Ok(later) = u8::try_from(d as u64 + wait) else { return 0 };
        let slot = (entry as usize * 31 + later as usize) % super::WAITED;
        let m = core.waited[slot];
        let state = if (m.0, m.1) == (entry, later) {
            m.2
        } else {
            let k = core.carries.all[entry as usize].with_target_due(later);
            let st = core.carries.intern(k);
            core.waited[slot] = (entry, later, st);
            st
        };
        let Some(&wsi) = core.sched_of.get(&(bi as u32, state, 0)) else { return 0 };
        let w = &core.scheds[wsi as usize];
        let Some(wf) = w.code else { return 0 };
        (first, last, body, waited) = (w.first, w.last, wf.body, Some(wait));
        debug_assert_eq!(core.carries.due[state as usize], Some(later));
        due = Some(later);
    }
    core.ring_from(c.ring);
    // The bus's time at the way's last issue, as leaving the chain there sets it.
    let (cyc, issue) = (core.sites[id as usize].cyc, core.sites[id as usize].last);
    if let Some(o) = issue {
        (c.run.last_now, c.run.last_set) = (now - cyc + o as u64, false);
    }
    if !c.run.last_set {
        bus.set_time(c.run.last_now);
        c.run.last_set = true;
    }
    // The fetch ([`FastCore::fill`]).
    let (began, when, target) = match due {
        Some(d) => {
            let when = now + d as u64;
            (when.saturating_sub(1), when, true)
        }
        None => {
            let when = now + core.carries.all[entry as usize].fetch_due() as u64;
            let words = (pc.wrapping_sub(core.fetch_from.1) / 4) as u64;
            let reach = core.fetch_from.0 + words.min(1 << 20);
            let room = core.recent[core.recent_at - FETCH_QUEUE] + 1;
            (reach.max(room).min(when.saturating_sub(1)), when, false)
        }
    };
    bus.set_fetch(began, when, target);
    bus.fetch(pc);
    let data = bus.bsc.fetched.expect("a fill says when its data was in");
    c.settle_at = bus.bsc.hit_free_from();
    // What `run_block` does then, if the block runs on in generated code: the same block
    // (its chain is good again), its last issue before the deadline, room in the history.
    let hold = bus.take_hold() as u64;
    let late = (data + 1).saturating_sub(now + first as u64);
    let same = bus.ic_epoch == core.epoch && matches!(core.block_at(bus, pc, cpu.fpscr, bi as u32 + 1), Ok((b, false)) if b == bi);
    c.run.dl = bus.mem.next_event().unwrap_or(u64::MAX);
    c.run.held += late + hold;
    c.deadline = c.chain_deadline(q, pending(c.pend).1);
    if !same || now + late + hold + last as u64 >= c.deadline || c.ring as *const u64 >= c.hist_limit {
        // Not so: the dispatcher's, from the fill on.
        c.run.held -= late + hold;
        bus.bsc.hold += hold as u32;
        core.prefilled = Some((pc, data));
        return 0;
    }
    if let Some(d) = due {
        core.fetch_from = ((now + d as u64).saturating_sub(1), pc & !3);
    }
    if let Some(wait) = waited {
        // The wait counted as the cache's, not the branch's (as `target_wait`).
        let pipe = unsafe { &mut *c.pipe };
        pipe.events[super::super::timing::mode::HOLD_IC] += wait;
        pipe.events[super::super::timing::mode::WAIT_BRANCH] = pipe.events[super::super::timing::mode::WAIT_BRANCH].wrapping_sub(wait);
        core.stats.waits += 1;
    }
    core.filled = Some(((bi, c.run.base), data, late, core.fetch_from, core.ifill_end));
    core.ifill_end = data + super::super::bsc::FILL_REST;
    core.fetch_from = (data, pc & !3);
    core.stats.fills += 1;
    core.stats.chain_fills += 1;
    // (The block's fetches are counted as hits, its first among them: that one was the
    // miss.)
    bus.stats.ic_hits = bus.stats.ic_hits.wrapping_sub(1);
    bus.bsc.fetched = None;
    bus.bsc.fetch_cached();
    body
}

/// A load or store at `a` that the path in generated code is not for, or cannot take as
/// things are, and that [`Code::mem`] has not taken itself (the cache's RAM mode's usual
/// cases: see there): `what` is [`site`]'s word with the access's size from bit 18 (and
/// [`TAIL`]), `offs` its issue's offset in the schedule and from bit 16 the last
/// issue's, `desc` where in the CPU the data is, from bit 14 where the base register is,
/// and in bits 28 and 29 whether that is incremented after or decremented before. A line
/// of P1 that waits or misses ([`hit_wait`]); whatever that leaves, and any other
/// address, through the bus ([`mem_slow`]). Then the data's move, the hit's count, the
/// base register and the history's record at the issue cycle. 0 when done, 1 when done
/// and the block is the block interpreter's from here, 2 when nothing is done and the
/// access is the helper's (an address not aligned among them).
pub(super) extern "C" fn mem_other<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, offs: u32, desc: u32) -> u32 {
    let (off, end) = (offs & 0xFFFF, offs >> 16);
    let (_, _, last, store) = site_of(what);
    let size = what >> 18 & 0xF;
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let bus = unsafe { &mut *c.bus };
    // (An address that is translated is the helper's too: the MMU is asked there.)
    if a & (size - 1) != 0 || (bus.mmu_on() && super::super::mmu::Mmu::area(a)) {
        return 2;
    }
    // The issue cycle (the clock has no wait of this access's in it yet).
    let issue = c.run.base + c.run.held + off as u64;
    let line = if a >> 29 == 4 && c.hit_ok != 0 { hit_wait::<P>(ctx, what, a, si, off, end) } else { std::ptr::null_mut::<Line>() };
    let cpu = c.cpu as *mut u8;
    let (data, base) = ((desc & 0x3FFF) as usize, (desc >> 14 & 0x3FFF) as usize);
    // SAFETY: `data` and `base` are places of registers in the CPU (`Mem`), the data's
    // eight bytes wide when the access is.
    let update = || unsafe {
        let r = cpu.add(base) as *mut u32;
        if desc >> 28 & 1 != 0 {
            r.write_unaligned(r.read_unaligned().wrapping_add(size));
        } else if desc >> 29 & 1 != 0 {
            r.write_unaligned(r.read_unaligned().wrapping_sub(size));
        }
    };
    let get = || unsafe {
        match size {
            8 => (cpu.add(data) as *const u64).read_unaligned(),
            _ => (cpu.add(data) as *const u32).read_unaligned() as u64,
        }
    };
    let put = |v: u64| unsafe {
        match size {
            8 => (cpu.add(data) as *mut u64).write_unaligned(v),
            _ => (cpu.add(data) as *mut u32).write_unaligned(v as u32),
        }
    };
    // (A byte or a word is sign-extended.)
    let wide = |v: u64| match size {
        1 => v as u8 as i8 as u32 as u64,
        2 => v as u16 as i16 as u32 as u64,
        4 => v as u32 as u64,
        _ => v,
    };
    if line.is_null() {
        if store != 0 {
            c.val = get();
        }
        if mem_slow::<P>(ctx, what, a, si, off, end) != 0 {
            return 2;
        }
        // (The base first: a load into its own base register leaves the data.)
        update();
        if store == 0 {
            put(wide(c.val));
        }
    } else {
        // SAFETY: a line of the cache's array; the access is aligned, so within it.
        let at = unsafe { (&raw mut (*line).data).cast::<u8>().add((a & 0x1F) as usize) };
        if store != 0 {
            let v = get();
            // SAFETY: as above.
            unsafe {
                match size {
                    1 => at.write(v as u8),
                    2 => (at as *mut u16).write_unaligned(v as u16),
                    4 => (at as *mut u32).write_unaligned(v as u32),
                    _ => (at as *mut u64).write_unaligned(v),
                }
                (*line).dirty = true;
                bus.stats.oc_store_hits = bus.stats.oc_store_hits.wrapping_add(1);
            }
            update();
        } else {
            // SAFETY: as above.
            let v = unsafe {
                match size {
                    1 => at.read() as u64,
                    2 => (at as *const u16).read_unaligned() as u64,
                    4 => (at as *const u32).read_unaligned() as u64,
                    _ => (at as *const u64).read_unaligned(),
                }
            };
            update();
            put(wide(v));
        }
        // (A miss was taken off the hits for this: `hit_wait`.)
        bus.stats.oc_hits = bus.stats.oc_hits.wrapping_add(1);
    }
    // SAFETY: the history has room for the block's records (its entry saw to it).
    unsafe {
        c.ring.write(issue);
        c.ring = c.ring.add(1);
    }
    (last == 0 && c.bail != 0) as u32
}

/// A load or store by instruction `i` at `a` that the inline paths and [`hit_wait`] leave
/// (a line or a victim outside system RAM, P0, P2 and P3, a store written through, a
/// store queue that must wait): the access through the bus, as the instruction makes it
/// under [`FastCore::one`] (`Timed` over [`FastTimer::access`]), and the run's account of
/// it as there. A store's data is in `Ctx::val`, where a load's is left. 0 when done, 2
/// when it is the helper's: the block's last instruction (the way out takes the bus's
/// time from the clock, which a wait would move), or an address among the CPU's own
/// registers and cache arrays (whose accesses the timer answers or stops at).
pub(super) extern "C" fn mem_slow<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    let r = mem_slow_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}

#[inline(always)]
fn mem_slow_step<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, q, n) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.q, &mut *c.n) };
    let (i, len, last, store) = site_of(what);
    // (The block's last instruction's is the helper's unless its way out can be one that
    // has the bus told already: [`TAIL`].)
    if (last != 0 && what & TAIL == 0) || a >= 0xF000_0000 {
        return 2;
    }
    let off = off as u64;
    let now = c.run.base + off + c.run.held;
    bus.set_time(now);
    match (store != 0, what >> 18 & 0xF) {
        (true, 1) => bus.write8(a, c.val as u8),
        (true, 2) => bus.write16(a, c.val as u16),
        (true, 4) => bus.write32(a, c.val as u32),
        (true, _) => bus.write64(a, (c.val as u32, (c.val >> 32) as u32)),
        (false, 1) => c.val = bus.read8(a) as u64,
        (false, 2) => c.val = bus.read16(a) as u64,
        (false, 4) => c.val = bus.read32(a) as u64,
        (false, _) => {
            let (lo, hi) = bus.read64(a);
            c.val = lo as u64 | (hi as u64) << 32;
        }
    }
    c.run.held += bus.take_hold() as u64;
    (c.run.last_now, c.run.last_set) = (now, true);
    c.run.dl = bus.mem.next_event().unwrap_or(u64::MAX);
    // The counts as after a helper's step.
    (c.run.steps, c.run.fetches) = (i as u64 + 1, i as u64 + 1);
    // (With the ways' counts still in rbp: their instructions and steps.)
    let (instrs, steps) = pending(c.pend);
    cpu.insns = c.run.insns0 + instrs + i as u64 + 1;
    if last != 0 {
        // The block is over. After a write outside memory the step boundary's check is
        // Rust's, at the clock the block's way out leaves (not this issue's): no chain
        // goes on from the way out, which comes back for it.
        if bus.mem.io_writes() != q.io {
            c.deadline = 0;
        } else if c.deadline != 0 {
            c.deadline = c.chain_deadline(q, pending(c.pend).1);
        }
        return 0;
    }
    // A write outside memory: the step boundary's check, as the helper makes it.
    if bus.mem.io_writes() != q.io {
        c.run.io = true;
        if *n + steps + c.run.steps < q.max && resume_io(cpu, bus, q, c.run.base + off + c.run.held) {
            c.run.io = false;
        }
    }
    if c.deadline != 0 {
        c.deadline = c.chain_deadline(q, pending(c.pend).1);
    }
    if !clear_ahead_at(&c.run, q, *n + steps, end, len) {
        c.run.is(core, si);
        c.run.i = i as usize + 1;
        c.bail = 1;
    }
    0
}

/// OCBI, OCBP, OCBWB and MOVCA.L (`what`'s bits 18 and 19: 1, 2, 3 and 0) by instruction
/// `i` at `a`: the cache's part of the instruction and the run's account of it, as
/// [`pref_slow`] makes them for PREF (MOVCA's store after its allocation too). 0 when done,
/// 2 when it is the helper's: the block's last instruction, an address among the CPU's own
/// registers and cache arrays, a MOVCA that would fault.
pub(super) extern "C" fn cache_slow<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    let r = cache_slow_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}

#[inline(always)]
fn cache_slow_step<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    use super::super::CacheOp;
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, q, n) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.q, &mut *c.n) };
    let (i, len, last, _) = site_of(what);
    let kind = what >> 18 & 3;
    if last != 0 || a >= 0xF000_0000 || (kind == 0 && a & 3 != 0) || (bus.mmu_on() && super::super::mmu::Mmu::area(a)) {
        return 2;
    }
    let off = off as u64;
    let now = c.run.base + off + c.run.held;
    bus.set_time(now);
    match kind {
        0 => {
            bus.cache_op(CacheOp::Movca, a);
            bus.write32(a, cpu.r[0]);
        }
        1 => bus.cache_op(CacheOp::Ocbi, a),
        2 => bus.cache_op(CacheOp::Ocbp, a),
        _ => bus.cache_op(CacheOp::Ocbwb, a),
    }
    c.run.held += bus.take_hold() as u64;
    (c.run.last_now, c.run.last_set) = (now, true);
    c.run.dl = bus.mem.next_event().unwrap_or(u64::MAX);
    // The counts as after a helper's step.
    (c.run.steps, c.run.fetches) = (i as u64 + 1, i as u64 + 1);
    // (With the ways' counts still in rbp: their instructions and steps.)
    let (instrs, steps) = pending(c.pend);
    cpu.insns = c.run.insns0 + instrs + i as u64 + 1;
    // A write outside memory: the step boundary's check, as the helper makes it.
    if bus.mem.io_writes() != q.io {
        c.run.io = true;
        if *n + steps + c.run.steps < q.max && resume_io(cpu, bus, q, c.run.base + off + c.run.held) {
            c.run.io = false;
        }
    }
    if c.deadline != 0 {
        c.deadline = c.chain_deadline(q, pending(c.pend).1);
    }
    if !clear_ahead_at(&c.run, q, *n + steps, end, len) {
        c.run.is(core, si);
        c.run.i = i as usize + 1;
        c.bail = 1;
    }
    0
}

/// OCBI, OCBP, OCBWB or MOVCA.L (`kind` as [`cache_slow`] takes it) on `@Rn`: a call of
/// [`cache_slow`], with the helper behind it.
#[allow(clippy::too_many_arguments)]
fn cacheop_op<P: PhysMem>(a: &mut Asm, cold: &mut Cold, kind: u32, n: u8, i: usize, last: bool, s: &Sched, helper: usize, exits: &mut Vec<usize>) {
    if (s.xmask | s.noacc) >> i & 1 != 0 || last {
        a.call_helper::<P>(i, helper, exits);
        return;
    }
    a.flush_hist();
    a.load(EAX, reg(n));
    a.set_base::<P>();
    a.st(true, R12, offset_of!(Ctx<P>, pend) as i32, RBP);
    // mov rdi, r12; mov esi, the place and the kind; mov edx, eax; mov ecx, si; mov r8d,
    // the issue's offset; mov r9d, the last issue's; mov rax, cache_slow; call rax; test
    // eax, eax
    a.b(&[0x4C, 0x89, 0xE7, 0xBE]);
    a.d32(site(i, s, last, false) | kind << 18);
    a.b(&[0x89, 0xC2, 0xB9]);
    a.d32(a.2);
    a.b(&[0x41, 0xB8]);
    a.d32(s.off[i]);
    a.b(&[0x41, 0xB9]);
    a.d32(s.last);
    a.b(&[0x48, 0xB8]);
    a.b(&(cache_slow::<P> as *const () as u64).to_le_bytes());
    a.b(&[0xFF, 0xD0, 0x85, 0xC0]);
    let declined = a.jcc(CC_NE);
    count(a, s.off[i]);
    a.flush_hist();
    a.ld(true, R14, R12, run_off::<P>(offset_of!(Run, base)));
    a.ins(true, &[0x03], R14, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
    a.alu_m(true, 7, R12, offset_of!(Ctx<P>, bail) as i32, 0);
    let bail = a.jcc(CC_NE);
    // The rest is out of the way ([`Cold`]).
    let cont = a.here();
    let Cold { a: c, into, back, exits: cexits, marks, .. } = cold;
    marks.push((c.0.len(), "cold cache op".to_string()));
    into.push((bail, c.0.len()));
    c.st(true, R12, offset_of!(Ctx<P>, ring) as i32, R13);
    c.mov_imm(EAX, INTERPRET);
    cexits.push(c.jmp());
    into.push((declined, c.0.len()));
    c.call_helper::<P>(i, helper, cexits);
    back.push((c.jmp(), cont));
}

/// The deadline for chains ([`Ctx::deadline`]): the devices' next event or the quiet run's
/// end, `d`, but no later than the steps left to the quiet run (`steps_left`, counted at
/// the clock `now` or before) are sure to last. No cycle issues more than two instructions;
/// four are allowed for here, and a block's worth of steps not yet counted. A chain that
/// stops for it comes back to Rust like one that stops for an event, and goes on with a new
/// deadline; with next to no steps left, nothing chains (0) and each block's entry is
/// Rust's, which counts them exactly.
pub(super) fn chain_deadline(d: u64, now: u64, steps_left: u64) -> u64 {
    let spare = steps_left.saturating_sub(2 * MAX_INS as u64 + 8) / 4;
    if spare == 0 { 0 } else { d.min(now.saturating_add(spare)).max(1) }
}

impl<P: PhysMem> Ctx<P> {
    /// [`chain_deadline`] as the run stands, with `pending` steps of ways out not yet
    /// taken off `room` (in ebp: [`way_counts`]).
    fn chain_deadline(&self, q: &Quiet, pending: u64) -> u64 {
        chain_deadline(q.until.min(self.run.dl), self.run.base + self.run.held, self.room.saturating_sub(pending))
    }
}

/// What the calls for a memory access or a PREF say of their place in one argument: the
/// instruction's index, how many the block's schedule has, whether it is the block's
/// last, and (an access) whether it is a store. The schedule's facts come as arguments
/// (its number, the instruction's issue offset, its last issue offset) so that the usual
/// case reads nothing of the schedule: that was two host cache misses a call.
fn site(i: usize, s: &Sched, last: bool, store: bool) -> u32 {
    debug_assert!(i < 256 && s.len < 256);
    i as u32 | s.len << 8 | (last as u32) << 16 | (store as u32) << 17
}

fn site_of(what: u32) -> (u32, u64, u32, u32) {
    (what & 0xFF, (what >> 8 & 0xFF) as u64, what >> 16 & 1, what >> 17 & 1)
}

/// In what [`site`] says, for [`hit_wait`]: the block's last instruction, with a way out of
/// its own beside the path for when it has waited ([`Tail`]): the wait can be taken.
const TAIL: u32 = 1 << 30;


/// Executable memory for generated code. It starts with the one epilogue every function
/// and thunk leaves by (they all have the same frame).
pub(super) struct Code {
    base: *mut u8,
    size: usize,
    used: usize,
    epi: usize,
    /// The one way in from Rust ([`BlockFn`]): the frame, then on to the body named.
    enter: usize,
    /// A hit's wait while a fill is in flight, for the hit the cycle after the fill's
    /// first pair and for one of the line that is filling ([`Code::new`]).
    waits: (usize, usize),
    /// Out of a chain by a way's stub, for a way to a known place and for one to the
    /// run's target ([`leave`]).
    leaves: (usize, usize),
    /// A memory access that the inline paths leave, called from its code beside the path
    /// ([`mem_other`]).
    mem: usize,
    /// A way in whose check of a line failed: the fill, if that is what it wants
    /// ([`fill_direct`]).
    fill: usize,
    /// An indirect way out whose slots are all in use: its target looked up in the table
    /// of targets ([`Ind`]).
    ind: usize,
    /// Whether a way out counts the performance-counter events of its instructions: only
    /// a counter that runs reads them ([`super::super::timing::Pipeline::counting`]), and
    /// the code is all given up when that changes ([`super::FastCore::drop_code`]).
    pub events: bool,
}

/// The table an indirect way out whose slots are all in use looks its target up in: by the
/// target's PC and [`ind_key`] (the state the way leaves and FPSCR's bits the target was
/// compiled for), the target's checked entry (as a slot would lead to it). Direct-mapped,
/// `1 << IND_BITS` entries; one whose PC is odd is empty. Every way's chains are undone
/// with it ([`unlink`]), and it is emptied then.
///
/// The table is every way's, so its key must say all a way's code assumes of where it
/// goes: two ways that leave in the same pipeline state but different FPSCR modes (one
/// with FR=0, one with FR=1, say) going to the same PC need different code. Keyed by the
/// state alone, the second found the first's and ran FR=0 code with FR=1, writing the
/// other register bank (Dead or Alive 2's title, 2026-12-07: the geometry wrong, then a
/// misaligned write).
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Ind {
    pub pc: u32,
    /// The [`ind_key`].
    pub carry: u32,
    pub code: usize,
}
pub(super) const IND_BITS: u32 = 12;
pub(super) const IND_EMPTY: Ind = Ind { pc: 1, carry: 0, code: 0 };

/// The key an indirect way looks a target up by in the table besides its PC: the state it
/// leaves (`carry`) in the low 22 bits and FPSCR's bits its code was compiled for
/// ([`super::KEY`]: RM, the exception enables, PR, SZ and FR, 10 bits) above. None for a
/// state past 22 bits (such a target is not put in the table: the way stays unlinked).
pub(super) fn ind_key(carry: u32, mode: u32) -> Option<u32> {
    debug_assert_eq!(mode & !super::KEY, 0);
    let packed = (mode & 3) | (mode >> 7 & 0x1F) << 2 | (mode >> 19 & 7) << 7;
    (carry < 1 << 22).then_some(carry | packed << 22)
}

/// The place in the table of (`pc`, `carry`), as the lookup's code computes it (`carry`
/// is the [`ind_key`]):
/// ((carry << 13) ^ pc) x 0x9E3779B1, its top `IND_BITS` bits.
pub(super) fn ind_slot(pc: u32, carry: u32) -> usize {
    ((carry << 13 ^ pc).wrapping_mul(0x9E37_79B1) >> (32 - IND_BITS)) as usize
}

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn madvise(addr: *mut c_void, len: usize, advice: i32) -> i32;
}

impl Drop for Code {
    fn drop(&mut self) {
        // SAFETY: the mapping is this one's own, and no function in it can run once the
        // core that owns it is gone.
        unsafe { munmap(self.base as *mut c_void, self.size) };
    }
}

impl Code {
    pub fn new<P: PhysMem>() -> Option<Self> {
        // Address space, taken up as it is written (a long run of a big game fills
        // 64 MB in a couple of minutes).
        const SIZE: usize = 512 << 20;
        // PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS.
        let p = unsafe { mmap(std::ptr::null_mut(), SIZE, 7, 0x22, -1, 0) };
        if p as isize == -1 {
            return None;
        }
        // MADV_HUGEPAGE: fewer pages for the host to map the code by (2% of the core's
        // time here). Refused: no matter.
        unsafe { madvise(p, SIZE, 14) };
        let mut c = Code { base: p as *mut u8, size: SIZE, used: 0, epi: 0, enter: 0, waits: (0, 0), leaves: (0, 0), mem: 0, fill: 0, ind: 0, events: true };
        // The way out of all generated code: what it counted in registers to where it is
        // kept ([`Asm::flush_hits`]), then add rsp, 8; pop rbp; pop r15; pop r14; pop r13;
        // pop r12; pop rbx; ret
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
        a.flush_hits::<P>();
        a.b(&[0x48, 0x83, 0xC4, 0x08, 0x5D, 0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, 0x5B, 0xC3]);
        c.epi = c.put(&a.0)?;
        // The way in: push rbx; push r12; push r13; push r14; push r15; push rbp; sub rsp, 8;
        // mov rbx, rdi; mov r12, rsi; xor r15d, r15d; xor ebp, ebp; the history's place and
        // the clock; jmp rdx (the body)
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
        a.b(&[0x53, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x55, 0x48, 0x83, 0xEC, 0x08, 0x48, 0x89, 0xFB, 0x49, 0x89, 0xF4, 0x45, 0x31, 0xFF, 0x31, 0xED]);
        a.ld(true, R13, R12, offset_of!(Ctx<P>, ring) as i32);
        a.ld(true, R14, R12, run_off::<P>(offset_of!(Run, base)));
        a.ins(true, &[0x03], R14, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
        a.b(&[0xFF, 0xE2]);
        c.enter = c.put(&a.0)?;
        map_out(c.enter, &[(0, "entry".to_string())], a.0.len(), &a.0);
        // A hit's wait while a fill is in flight ([`Bsc::hit`]), called from a memory
        // access's code beside its path: the address in eax, its issue cycle in rsi, the
        // bus's settle cycle's place in rcx, the schedule's last issue offset in r8. What
        // `hit_wait` does for such a hit when the block goes on after it: the wait is
        // counted and the clock (r14) and the run's holds move by it; ZF says so. Without
        // ZF nothing is done and the access is `hit_wait`'s: the wait would take the
        // block's last issue to the chains' deadline (which is no later than anything
        // that ends the block's run: `clear_ahead_at`), or a step before left something
        // for the block interpreter. Keeps rax, rdx and rsi.
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
        // The cycle after the fill's first pair, any line: one cycle. mov r9d, 1
        a.b(&[0x41, 0xB9, 1, 0, 0, 0]);
        let one = a.jmp();
        // A word of the line that is filling: pairs come in order from the one that
        // missed, the first usable two cycles after it came, the others three, and none
        // before the line is usable at all.
        let fill = a.0.len();
        a.b(&[0x89, 0xC7, 0xC1, 0xEF, 0x03]); // mov edi, eax; shr edi, 3 (the pair)
        a.ld(false, R9, RCX, Bsc::WORD_FROM_SETTLE);
        a.b(&[0x41, 0xD1, 0xE9]); // shr r9d, 1
        a.b(&[0x44, 0x29, 0xCF, 0x83, 0xE7, 0x03]); // sub edi, r9d; and edi, 3: k
        a.ld(true, R9, RCX, Bsc::FIRST_FROM_SETTLE);
        a.b(&[0x4D, 0x8D, 0x4C, 0x79, 0x03]); // lea r9, [r9 + rdi*2 + 3]
        a.b(&[0x83, 0xFF, 0x01, 0x49, 0x83, 0xD9, 0x00]); // cmp edi, 1; sbb r9, 0 (k = 0: 2)
        a.ld(true, R10, RCX, Bsc::USABLE_FROM_SETTLE);
        a.b(&[0x4D, 0x39, 0xD1, 0x4D, 0x0F, 0x42, 0xCA]); // cmp r9, r10; cmovb r9, r10
        // The access is on the bus two cycles after its issue: the wait from there.
        a.lea(R10, RSI, 2);
        a.b(&[0x4D, 0x29, 0xD1]); // sub r9, r10
        let none = a.jcc(CC_BE);
        a.patch(one);
        a.b(&[0x4F, 0x8D, 0x14, 0x0E, 0x4D, 0x01, 0xC2]); // lea r10, [r14 + r9]; add r10, r8
        a.ins(true, &[0x3B], R10, Rm::M(R12, offset_of!(Ctx<P>, deadline) as i32), &[]);
        let late = a.jcc(CC_AE);
        a.ins(false, &[0x80], 7, Rm::M(R12, run_off::<P>(offset_of!(Run, io))), &[0]);
        let io = a.jcc(CC_NE);
        a.ins(false, &[0x80], 7, Rm::M(R12, run_off::<P>(offset_of!(Run, ic))), &[0]);
        let ic = a.jcc(CC_NE);
        a.ins(true, &[0x01], R9, Rm::M(RCX, Bsc::HOLD_OC_FROM_SETTLE), &[]);
        a.ins(true, &[0x01], R9, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
        a.b(&[0x4D, 0x01, 0xCE]); // add r14, r9
        a.patch(none);
        a.b(&[0x45, 0x31, 0xC9, 0xC3]); // xor r9d, r9d; ret
        a.patch(late);
        a.patch(io);
        a.patch(ic);
        a.b(&[0x48, 0x85, 0xE4, 0xC3]); // test rsp, rsp; ret
        let at = c.put(&a.0)?;
        c.waits = (at, at + fill);
        map_out(at, &[(0, "wait".to_string())], a.0.len(), &a.0);
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
        let (target, out) = leave::<P>(&mut a);
        let at = c.next();
        let rel = (c.epi as i64 - (at + out + 4) as i64) as i32;
        a.0[out..out + 4].copy_from_slice(&rel.to_le_bytes());
        let at = c.put(&a.0)?;
        c.leaves = (at, at + target);
        map_out(at, &[(0, "leave".to_string())], a.0.len(), &a.0);
        // A memory access that the inline paths leave ([`mem_other`]), called from its
        // code beside the path with the address in eax and in esi, ecx, r8d and r9d what
        // `mem_other` takes after it. The history's place and the run's clock base go to
        // where Rust reads them, and the ways' counts; they and the clock come back as
        // Rust leaves them. Returns with ZF if the access is done; without, eax is 2 if
        // it is the helper's, nothing done, or 3 (below). If the block cannot go on in generated code after it,
        // the piece leaves for the block interpreter itself.
        // First, here, what the cache's RAM mode (`CCR.ORA`) makes usual and needs nothing
        // of Rust (as `mem_other` describes them; a program that keeps its data there
        // makes every access one of these): an aligned access to the RAM half, or a load
        // of P1 that hits the cache half with nothing in flight (counted in r15). The
        // registers Rust is given are kept until one of those is certain.
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
        let mut rust = Vec::new();
        // mov edi, esi; shr edi, 18; and edi, 15; lea edx, [rdi - 1]; test eax, edx
        a.b(&[0x89, 0xF7, 0xC1, 0xEF, 0x12, 0x83, 0xE7, 0x0F, 0x8D, 0x57, 0xFF, 0x85, 0xD0]);
        rust.push(a.jcc(CC_NE));
        a.alu_m(true, 7, R12, offset_of!(Ctx<P>, ora_ok) as i32, 0);
        rust.push(a.jcc(CC_E));
        a.b(&[0x89, 0xC2, 0xC1, 0xEA, 0x1A, 0x83, 0xFA, 0x1F]); // mov edx, eax; shr edx, 26; cmp edx, 0x1F
        let ram = a.jcc(CC_E);
        a.b(&[0x0F, 0xBA, 0xE6, 0x11]); // bt esi, 17: a store
        rust.push(a.jcc(CC_C));
        a.alu_m(true, 7, R12, offset_of!(Ctx<P>, hit_ok) as i32, 0);
        rust.push(a.jcc(CC_NE));
        a.b(&[0x89, 0xC7, 0xC1, 0xEF, 0x1D, 0x83, 0xFF, 0x04]); // mov edi, eax; shr edi, 29; cmp edi, 4
        rust.push(a.jcc(CC_NE));
        a.b(&[0x83, 0xE2, 0x07, 0x83, 0xFA, 0x07]); // and edx, 7; cmp edx, 7
        rust.push(a.jcc(CC_E));
        // The line: mov edx, eax; shr edx, 5; and edx, 0xFF; shl rdx, 6; add rdx, the array
        const { assert!(std::mem::size_of::<Line>() == 64) };
        a.b(&[0x89, 0xC2, 0xC1, 0xEA, 0x05, 0x81, 0xE2, 0xFF, 0, 0, 0, 0x48, 0xC1, 0xE2, 0x06]);
        a.ins(true, &[0x03], RDX, Rm::M(R12, offset_of!(Ctx<P>, oc) as i32), &[]);
        a.ins(false, &[0x80], 7, Rm::M(RDX, offset_of!(Line, valid) as i32), &[0]);
        rust.push(a.jcc(CC_E));
        a.b(&[0x89, 0xC7, 0xC1, 0xEF, 0x0A, 0x81, 0xE7, 0xFF, 0xFF, 0x07, 0x00]); // mov edi, eax; shr edi, 10; and edi, 0x7FFFF
        a.ins(false, &[0x3B], RDI, Rm::M(RDX, offset_of!(Line, tag) as i32), &[]);
        rust.push(a.jcc(CC_NE));
        // Settled by the issue cycle: movzx edi, r8w; add rdi, r14; cmp [settle], rdi
        a.b(&[0x41, 0x0F, 0xB7, 0xF8, 0x4C, 0x01, 0xF7]);
        a.ld(true, R10, R12, offset_of!(Ctx<P>, settle) as i32);
        a.ins(true, &[0x39], RDI, Rm::M(R10, 0), &[]);
        rust.push(a.jcc(CC_A));
        a.b(&[0x49, 0xFF, 0xC7]); // inc r15
        let have = a.jmp();
        // The RAM half: ... and edx, 0xFF; or edx, 0x100; ...
        a.patch(ram);
        a.b(&[0x89, 0xC2, 0xC1, 0xEA, 0x05, 0x81, 0xE2, 0xFF, 0, 0, 0, 0x81, 0xCA, 0x00, 0x01, 0, 0, 0x48, 0xC1, 0xE2, 0x06]);
        a.ins(true, &[0x03], RDX, Rm::M(R12, offset_of!(Ctx<P>, oc) as i32), &[]);
        a.patch(have);
        // (Whether the access has a way out of its own beside the path, [`TAIL`], for the
        // end: mov r10d, esi; shr r10d, 30; and r10d, 1)
        const { assert!(TAIL == 1 << 30) };
        a.b(&[0x41, 0x89, 0xF2, 0x41, 0xC1, 0xEA, 0x1E, 0x41, 0x83, 0xE2, 0x01]);
        // The data's move: its bytes in the line at rdx, its register at rdi, the size in
        // ecx. and eax, 0x1F; lea rdx, [rdx + rax + data]; mov edi, r9d; and edi, 0x3FFF;
        // add rdi, rbx; mov ecx, esi; shr ecx, 18; and ecx, 15
        a.b(&[0x83, 0xE0, 0x1F, 0x48, 0x8D, 0x54, 0x02, offset_of!(Line, data) as u8]);
        a.b(&[0x44, 0x89, 0xCF, 0x81, 0xE7, 0xFF, 0x3F, 0, 0, 0x48, 0x01, 0xDF]);
        a.b(&[0x89, 0xF1, 0xC1, 0xE9, 0x12, 0x83, 0xE1, 0x0F]);
        // The base register's update (r9d's bits 28 and 29; the register's place from
        // bit 14): test r9d, 0x30000000; mov esi, r9d; shr esi, 14; and esi, 0x3FFF;
        // bt r9d, 28; add or sub [rbx + rsi], ecx
        let update = |a: &mut Asm| {
            a.b(&[0x41, 0xF7, 0xC1, 0, 0, 0, 0x30]);
            let none = a.jcc(CC_E);
            a.b(&[0x44, 0x89, 0xCE, 0xC1, 0xEE, 0x0E, 0x81, 0xE6, 0xFF, 0x3F, 0, 0]);
            a.b(&[0x41, 0x0F, 0xBA, 0xE1, 0x1C]);
            let dec = a.jcc(CC_AE);
            a.b(&[0x01, 0x0C, 0x33]);
            let over = a.jmp();
            a.patch(dec);
            a.b(&[0x29, 0x0C, 0x33]);
            a.patch(over);
            a.patch(none);
        };
        let mut done = Vec::new();
        a.b(&[0x0F, 0xBA, 0xE6, 0x11]); // bt esi, 17
        let store = a.jcc(CC_C);
        // A load: four bytes, a word or a byte sign-extended, or eight.
        a.b(&[0x83, 0xF9, 0x04]);
        let not4 = a.jcc(CC_NE);
        a.b(&[0x8B, 0x02]); // mov eax, [rdx]
        let four = a.jmp();
        a.patch(not4);
        a.b(&[0x83, 0xF9, 0x02]);
        let not2 = a.jcc(CC_NE);
        a.b(&[0x0F, 0xBF, 0x02]); // movsx eax, word [rdx]
        let two = a.jmp();
        a.patch(not2);
        a.b(&[0x83, 0xF9, 0x01]);
        let not1 = a.jcc(CC_NE);
        a.b(&[0x0F, 0xBE, 0x02]); // movsx eax, byte [rdx]
        let one = a.jmp();
        a.patch(not1);
        a.b(&[0x48, 0x8B, 0x02]); // mov rax, [rdx]
        update(&mut a);
        a.b(&[0x48, 0x89, 0x07]); // mov [rdi], rax
        done.push(a.jmp());
        a.patch(four);
        a.patch(two);
        a.patch(one);
        // (The base first: a load into its own base register leaves the data.)
        update(&mut a);
        a.b(&[0x89, 0x07]); // mov [rdi], eax
        done.push(a.jmp());
        // A store (to the RAM half: nothing is marked or counted).
        a.patch(store);
        a.b(&[0x8B, 0x07]); // mov eax, [rdi]
        a.b(&[0x83, 0xF9, 0x04]);
        let not4 = a.jcc(CC_NE);
        a.b(&[0x89, 0x02]); // mov [rdx], eax
        let four = a.jmp();
        a.patch(not4);
        a.b(&[0x83, 0xF9, 0x02]);
        let not2 = a.jcc(CC_NE);
        a.b(&[0x66, 0x89, 0x02]); // mov [rdx], ax
        let two = a.jmp();
        a.patch(not2);
        a.b(&[0x83, 0xF9, 0x01]);
        let not1 = a.jcc(CC_NE);
        a.b(&[0x88, 0x02]); // mov [rdx], al
        let one = a.jmp();
        a.patch(not1);
        a.b(&[0x48, 0x8B, 0x07, 0x48, 0x89, 0x02]); // mov rax, [rdi]; mov [rdx], rax
        a.patch(four);
        a.patch(two);
        a.patch(one);
        update(&mut a);
        for j in done {
            a.patch(j);
        }
        // The history's record, at the issue cycle: movzx edi, r8w; add rdi, r14
        a.b(&[0x41, 0x0F, 0xB7, 0xF8, 0x4C, 0x01, 0xF7]);
        a.st(true, R13, 0, RDI);
        a.alu_r(true, 0, R13, 8);
        // Done, with ZF; but 3 and no ZF for an access with a way out of its own, which is
        // not for this (the bus has not been told the issue: the block's own way out
        // says it): lea eax, [r10 + r10*2]; test eax, eax; ret
        a.b(&[0x43, 0x8D, 0x04, 0x52, 0x85, 0xC0, 0xC3]);
        for j in rust {
            a.patch(j);
        }
        // Most of what comes here is a miss of the cache's, whose fill reads the line from
        // RAM: ask the host for it now, so that its miss (if it is one) runs while the call
        // is made. (An address not in RAM asks for some line of it: no harm.) mov edx, eax;
        // and edx, 0xFFFFE0; add rdx, [ram]; prefetcht0 [rdx]
        a.b(&[0x89, 0xC2, 0x81, 0xE2, 0xE0, 0xFF, 0xFF, 0x00]);
        a.ins(true, &[0x03], RDX, Rm::M(R12, offset_of!(Ctx<P>, ram) as i32), &[]);
        a.b(&[0x0F, 0x18, 0x0A]);
        a.st(true, R12, offset_of!(Ctx<P>, ring) as i32, R13);
        a.b(&[0x4C, 0x89, 0xF7]); // mov rdi, r14
        a.ins(true, &[0x2B], RDI, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
        a.st(true, R12, run_off::<P>(offset_of!(Run, base)), RDI);
        a.st(true, R12, offset_of!(Ctx<P>, pend) as i32, RBP);
        // mov rdi, r12; mov edx, eax; sub rsp, 8 (the stack as a call wants it); mov rax,
        // mem_other; call rax; add rsp, 8
        a.b(&[0x4C, 0x89, 0xE7, 0x89, 0xC2, 0x48, 0x83, 0xEC, 0x08, 0x48, 0xB8]);
        a.b(&(mem_other::<P> as *const () as u64).to_le_bytes());
        a.b(&[0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x08]);
        a.ld(true, R13, R12, offset_of!(Ctx<P>, ring) as i32);
        a.ld(true, R14, R12, run_off::<P>(offset_of!(Run, base)));
        a.ins(true, &[0x03], R14, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
        a.b(&[0x83, 0xF8, 0x01]); // cmp eax, 1
        let bail = a.jcc(CC_E);
        a.b(&[0x85, 0xC0, 0xC3]); // test eax, eax; ret
        a.patch(bail);
        a.b(&[0x48, 0x83, 0xC4, 0x08]); // add rsp, 8: no return
        a.mov_imm(EAX, INTERPRET);
        let out = a.jmp();
        let at = c.next();
        let rel = (c.epi as i64 - (at + out + 4) as i64) as i32;
        a.0[out..out + 4].copy_from_slice(&rel.to_le_bytes());
        c.mem = c.put(&a.0)?;
        map_out(c.mem, &[(0, "mem other".to_string())], a.0.len(), &a.0);
        // A way in whose check of a line failed (jumped to from before the way in, the
        // function's schedule in esi; r11 names the stub of the way out that led here):
        // if the line is just not in the cache, [`fill_direct`] fills it and the chain
        // goes on into the body it gives back; else out by the stub. The history's place,
        // the run's clock base and the ways' counts as for any call into Rust; r11 keeps
        // in the frame's spare slot.
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
        a.st(true, R12, offset_of!(Ctx<P>, ring) as i32, R13);
        a.b(&[0x4C, 0x89, 0xF7]); // mov rdi, r14
        a.ins(true, &[0x2B], RDI, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
        a.st(true, R12, run_off::<P>(offset_of!(Run, base)), RDI);
        a.st(true, R12, offset_of!(Ctx<P>, pend) as i32, RBP);
        // mov [rsp], r11; mov rdi, r12; mov rdx, r11; mov rax, fill_direct; call rax;
        // mov r11, [rsp]; test rax, rax; jz out
        a.b(&[0x4C, 0x89, 0x1C, 0x24, 0x4C, 0x89, 0xE7, 0x4C, 0x89, 0xDA, 0x48, 0xB8]);
        a.b(&(fill_direct::<P> as *const () as u64).to_le_bytes());
        a.b(&[0xFF, 0xD0, 0x4C, 0x8B, 0x1C, 0x24, 0x48, 0x85, 0xC0, 0x74, 0x00]);
        let out = a.0.len();
        a.ld(true, R14, R12, run_off::<P>(offset_of!(Run, base)));
        a.ins(true, &[0x03], R14, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
        a.b(&[0xFF, 0xE0]); // jmp rax
        a.0[out - 1] = (a.0.len() - out) as u8;
        a.b(&[0x41, 0xFF, 0xE3]); // jmp r11
        c.fill = c.put(&a.0)?;
        map_out(c.fill, &[(0, "fill".to_string())], a.0.len(), &a.0);
        // An indirect way out past its slots (the target in eax, its [`ind_key`] (the state
        // the way leaves and its FPSCR mode) in ecx, its stub in rsi; r11 is where the
        // target's checks go if one fails): the target's entry from the table ([`Ind`]),
        // else out by the stub, as a way not linked. mov edx, ecx; shl edx, 13; xor edx, eax; imul edx, edx, 0x9E3779B1; shr
        // edx, 32 - IND_BITS; shl rdx, 4; add rdx, [ind]; cmp eax, [rdx]; jne out; cmp
        // ecx, [rdx + 4]; jne out; jmp [rdx + 8]; out: jmp rsi
        const { assert!(std::mem::size_of::<Ind>() == 16) };
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
        a.b(&[0x89, 0xCA, 0xC1, 0xE2, 0x0D, 0x31, 0xC2, 0x69, 0xD2]);
        a.d32(0x9E37_79B1);
        a.b(&[0xC1, 0xEA, (32 - IND_BITS) as u8, 0x48, 0xC1, 0xE2, 0x04]);
        a.ins(true, &[0x03], RDX, Rm::M(R12, offset_of!(Ctx<P>, ind) as i32), &[]);
        a.b(&[0x3B, 0x02, 0x75, 0x08, 0x3B, 0x4A, 0x04, 0x75, 0x03, 0xFF, 0x62, 0x08, 0xFF, 0xE6]);
        c.ind = c.put(&a.0)?;
        map_out(c.ind, &[(0, "ind".to_string())], a.0.len(), &a.0);
        Some(c)
    }

    pub fn used(&self) -> usize {
        self.used
    }

    /// Where the next [`Code::put`] puts its bytes.
    fn next(&self) -> usize {
        self.base as usize + ((self.used + 15) & !15)
    }

    /// Where the [`Code::put`] after one of `first` bytes puts its bytes.
    fn next_after(&self, first: usize) -> usize {
        (self.next() + first + 15) & !15
    }

    /// Whether there is room for two pieces of these sizes.
    fn room(&self, first: usize, second: usize) -> bool {
        self.next_after(first) + second <= self.base as usize + self.size
    }

    /// Copy `bytes` in; their address, if there is room.
    fn put(&mut self, bytes: &[u8]) -> Option<usize> {
        let at = (self.used + 15) & !15;
        if at + bytes.len() > self.size {
            return None;
        }
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(at), bytes.len()) };
        self.used = at + bytes.len();
        Some(self.base as usize + at)
    }

    /// Point the `rel32` at address `at` (inside this code) to `to`.
    fn patch_rel(&mut self, at: usize, to: usize) {
        debug_assert!(at >= self.base as usize && at + 4 <= self.base as usize + self.size);
        let rel = (to as i64 - (at as i64 + 4)) as i32;
        // SAFETY: inside the mapping (above); nothing runs generated code while it is patched.
        unsafe { (at as *mut [u8; 4]).write_unaligned(rel.to_le_bytes()) };
    }

    /// Write the `imm32` at `at`.
    fn patch_imm(&mut self, at: usize, v: u32) {
        debug_assert!(at >= self.base as usize && at + 4 <= self.base as usize + self.size);
        // SAFETY: as in `patch_rel`.
        unsafe { (at as *mut [u8; 4]).write_unaligned(v.to_le_bytes()) };
    }
}

/// A block's code for one schedule: its body, which Rust enters by `entry` (the same for
/// all: [`Code::enter`]), and before the body the checks a chain from another block's way
/// out comes in by (`checked`: `rbx`, `r12`, `r13` set up, `r14` the clock at the block's
/// base, `r11` where to go if a check fails). `wants` is the first of the `checks` numbers
/// that the checks want in the instruction cache's lines ([`CHECK`] bytes apart).
#[derive(Clone, Copy)]
pub(super) struct Compiled {
    pub entry: BlockFn,
    pub body: usize,
    pub checked: usize,
    pub wants: usize,
    pub checks: u8,
    /// Where a check that fails goes, and (0: none) the first of the [`WAIT_SLOTS`] slots
    /// for targets that wait for a fill ([`link_wait`]).
    pub fail: usize,
    pub waits: usize,
}

/// The slots a checked entry has for a target due while a line is going into the
/// instruction cache, and a slot's size: `cmp rax, imm32` (when the target is due after
/// the wait, at 2; all ones: not in use) and `je rel32` (the chain for that wait, at 8).
const WAIT_SLOTS: usize = 4;
const WAIT_SLOT: usize = 12;

/// One check of a line's contents at a block's checked entry: `cmp dword [rdx + disp32],
/// imm32` (the number wanted, at 6) and `jne rel32`.
const CHECK: usize = 16;

/// The instruction-cache slots an indirect way out has for its targets, and a slot's size:
/// `cmp eax, imm32` (the target, at 1) and `je rel32` (its chain, at 7).
const IC_SLOTS: u8 = 4;
const SLOT: usize = 11;

/// A way out of a compiled block that can be chained into its successor: where its jump is
/// (`rel32`), the way's cycles and exit state, and for an indirect way (a target in a
/// register) its inline cache of targets, or for a direct one the PC it goes to.
pub(super) struct LinkSite {
    /// The way's cycles and its last issue's offset in its block (none: the bus has been
    /// told), as its stub has them: for a fill made where the chain goes on
    /// ([`fill_direct`]).
    pub cyc: u64,
    pub last: Option<u32>,
    pub jmp: usize,
    /// The pipeline's state the way leaves (the entry state of what it chains into).
    pub carry: u32,
    /// The first of the [`IC_SLOTS`] slots (`cmp eax, imm32; je rel32`, [`SLOT`] bytes
    /// each) of its last piece of them, and how many of those are in use. (`jmp` is the
    /// jump after that piece.)
    pub slots: Option<(usize, u8)>,
    /// What it is linked to: each target's PC, its block (plus one) and the slot the
    /// chain is in.
    pub to: Vec<(u32, usize, usize)>,
    /// Its stub: where it leads while it is not linked.
    pub stub: usize,
    /// For an indirect way: its piece that looks the target up in the table ([`Ind`])
    /// once its slots are all in use (`mov ecx, its state; mov rsi, its stub; jmp` the
    /// lookup), made when first needed, and whether the way leads there now.
    pub tramp: Option<usize>,
    pub hashed: bool,
    /// `jmp` and the slots as its function was generated ([`unlink`]).
    pub home: (usize, Option<usize>),
}

/// The targets an indirect way out keeps a note of (beyond its slots they are in the
/// table, [`Ind`], which needs no note: this is for `link`'s `again`).
const TARGETS: usize = 256;


/// What a chain into a block's function for a schedule checks and sets: the block's
/// validity cell, the most cycles to its last issue and its instructions (the step budget),
/// the target's fetch due (the wait for a fill), the run's identity, the body.
pub(super) struct Target {
    /// What the instruction cache holds while the block is what a fetch finds
    /// ([`super::Checks`]): places in [`Ctx::ident`] and the number wanted in each.
    pub checks: Vec<(usize, u32)>,
    pub bi: usize,
    pub pc: u32,
    /// FPSCR's bits its code was compiled for ([`super::KEY`]).
    pub mode: u32,
    /// Its code: where a chain comes in, and where its checks' numbers are.
    pub code: Compiled,
}

/// The function generated for a block's schedule: `(cpu, ctx) -> status`.
pub(super) type BlockFn = unsafe extern "C" fn(*mut Cpu, *mut c_void, usize) -> u32;

// ----- encoding -------------------------------------------------------------------------

const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RBX: u8 = 3;
const RBP: u8 = 5;
const RSI: u8 = 6;
const RDI: u8 = 7;
const R9: u8 = 9;
const R10: u8 = 10;
const R12: u8 = 12;
const R13: u8 = 13;
const R14: u8 = 14;
const R15: u8 = 15;
/// The 32-bit names of the scratch registers the register-only forms use.
const EAX: u8 = RAX;
const ECX: u8 = RCX;
const EDX: u8 = RDX;
const EDI: u8 = RDI;
const ESI: u8 = RSI;
use super::super::decode::Sys;
use super::super::sr;

/// An operand: a register, or memory at `base + disp`.
#[derive(Clone, Copy)]
enum Rm {
    R(u8),
    M(u8, i32),
}

/// The parts of a block's function that run less (a miss's call, the store queues, the
/// helper behind an inline path, the ways' stubs), generated beside its body and put
/// right after it, so that the instructions' usual paths lie one after another: what
/// follows a memory access's hit is the next instruction, not a jump over 500 bytes.
/// (Measured: all of them together in a part of the code of their own, far from the
/// bodies, is 2.3% slower. They run often enough to want their function's neighbourhood.)
struct Cold {
    a: Asm,
    /// What its pieces are, for the map ([`map_out`]).
    marks: Vec<(usize, String)>,
    /// Jumps from the body into here: where each one's rel32 is in the body, where it goes.
    into: Vec<(usize, usize)>,
    /// Jumps from here back into the body: where each one's rel32 is here, where it goes.
    back: Vec<(usize, usize)>,
    /// Jumps from here to the way out of the function.
    exits: Vec<usize>,
    /// Jumps and calls from here to the shared pieces ([`Code::new`]): where each one's
    /// rel32 is here, and the piece.
    to: Vec<(usize, usize)>,
}

/// Code being generated, the fetch-history records written since `r13` last moved (they
/// are at `r13 + 8 * k`), and the schedule it is generated for (what its calls into Rust
/// say the run is).
/// (Its last field: the shared pieces for a hit's wait, [`Code::waits`], and the one for
/// a memory access the inline paths leave, [`Code::mem`].)
/// Field 4: where the code was when [`set_t`] last ended, so that ecx holds SR and edx T
/// there ([`NO_T`]: nowhere). A place something jumps to is taken by [`Asm::here`], which
/// forgets it. Field 5: whether ways out count their events ([`Code::events`]).
struct Asm(Vec<u8>, i32, u32, (usize, usize, usize), usize, bool);

const NO_T: usize = usize::MAX;

impl Asm {
    fn b(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn d32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    /// An instruction: REX (W, and the extensions the registers need), `opc`, the
    /// ModRM for `reg` (a register or a digit) and `rm`, the displacement, then `imm`.
    fn ins(&mut self, w: bool, opc: &[u8], reg: u8, rm: Rm, imm: &[u8]) {
        let (base, disp) = match rm {
            Rm::R(r) => (r, None),
            Rm::M(b, d) => (b, Some(d)),
        };
        let rex = 0x40 | (w as u8) << 3 | (reg >> 3) << 2 | (base >> 3);
        if rex != 0x40 {
            self.0.push(rex);
        }
        self.b(opc);
        match disp {
            None => self.0.push(0xC0 | (reg & 7) << 3 | (base & 7)),
            Some(d) => {
                // The shortest form: no displacement, a byte, or four (the code is
                // smaller by a fifth for it, and what is hot of it closer together).
                let form = if d == 0 && base & 7 != 5 { 0x00 } else if (-128..128).contains(&d) { 0x40 } else { 0x80 };
                self.0.push(form | (reg & 7) << 3 | (base & 7));
                if base & 7 == 4 {
                    self.0.push(0x24);
                }
                match form {
                    0x40 => self.0.push(d as u8),
                    0x80 => self.d32(d as u32),
                    _ => {}
                }
            }
        }
        self.b(imm);
    }
    /// `mov r32, [rbx + disp]` (the CPU's registers and SR).
    fn load(&mut self, r: u8, disp: usize) {
        self.ins(false, &[0x8B], r, Rm::M(RBX, disp as i32), &[]);
    }
    /// `mov [rbx + disp], r32`.
    fn store(&mut self, disp: usize, r: u8) {
        self.ins(false, &[0x89], r, Rm::M(RBX, disp as i32), &[]);
    }
    /// `mov r, [base + disp]` (32 or 64 bits).
    fn ld(&mut self, w: bool, r: u8, base: u8, disp: i32) {
        self.ins(w, &[0x8B], r, Rm::M(base, disp), &[]);
    }
    /// `mov [base + disp], r`.
    fn st(&mut self, w: bool, base: u8, disp: i32, r: u8) {
        self.ins(w, &[0x89], r, Rm::M(base, disp), &[]);
    }
    /// `lea r, [base + disp]`.
    fn lea(&mut self, r: u8, base: u8, disp: i32) {
        self.ins(true, &[0x8D], r, Rm::M(base, disp), &[]);
    }
    /// `mov dword/qword [base + disp], imm32`.
    fn mov_mi(&mut self, w: bool, base: u8, disp: i32, v: i32) {
        self.ins(w, &[0xC7], 0, Rm::M(base, disp), &v.to_le_bytes());
    }
    /// `mov byte [base + disp], v`.
    fn mov_mi8(&mut self, base: u8, disp: i32, v: u8) {
        self.ins(false, &[0xC6], 0, Rm::M(base, disp), &[v]);
    }
    /// `add [base + disp], imm` (digit 0), or any ALU digit.
    fn alu_m(&mut self, w: bool, digit: u8, base: u8, disp: i32, v: i32) {
        self.alu(w, digit, Rm::M(base, disp), v);
    }
    /// `op r, imm` on a register, any ALU digit (ADD 0, OR 1, AND 4, SUB 5, XOR 6, CMP 7).
    fn alu_r(&mut self, w: bool, digit: u8, r: u8, v: i32) {
        self.alu(w, digit, Rm::R(r), v);
    }
    fn alu(&mut self, w: bool, digit: u8, rm: Rm, v: i32) {
        if (-128..128).contains(&v) {
            self.ins(w, &[0x83], digit, rm, &[v as u8]);
        } else {
            self.ins(w, &[0x81], digit, rm, &v.to_le_bytes());
        }
    }
    /// `op dst, src` with op the r/m32, r32 opcode (ADD 01, OR 09, AND 21, SUB 29, XOR
    /// 31, CMP 39, TEST 85).
    fn rr(&mut self, op: u8, dst: u8, src: u8) {
        self.b(&[op, 0xC0 | src << 3 | dst]);
    }
    /// `op dst, src` on 64-bit registers (below 8).
    fn rr64(&mut self, op: u8, dst: u8, src: u8) {
        self.b(&[0x48, op, 0xC0 | src << 3 | dst]);
    }
    /// `mov r32, imm32`.
    fn mov_imm(&mut self, r: u8, v: u32) {
        self.b(&[0xB8 + r]);
        self.d32(v);
    }
    /// `F7 /digit dst` (NOT 2, NEG 3).
    fn un(&mut self, digit: u8, dst: u8) {
        self.b(&[0xF7, 0xC0 | digit << 3 | dst]);
    }
    /// `C1 /digit dst, n` (ROL 0, ROR 1, SHL 4, SHR 5, SAR 7).
    fn shift(&mut self, digit: u8, dst: u8, n: u8) {
        self.b(&[0xC1, 0xC0 | digit << 3 | dst, n]);
    }
    /// `setcc dl; movzx edx, dl`.
    fn setcc_edx(&mut self, cc: u8) {
        self.b(&[0x0F, 0x90 | cc, 0xC2, 0x0F, 0xB6, 0xD2]);
    }
    /// `jcc rel32` to be patched; where the displacement is.
    fn jcc(&mut self, cc: u8) -> usize {
        self.b(&[0x0F, 0x80 | cc]);
        self.d32(0);
        self.0.len() - 4
    }
    fn jmp(&mut self) -> usize {
        self.b(&[0xE9]);
        self.d32(0);
        self.0.len() - 4
    }
    /// Where the code is, as a place jumped to.
    fn here(&mut self) -> usize {
        self.4 = NO_T;
        self.0.len()
    }
    /// Whether ecx and edx still hold SR and T from [`set_t`].
    fn t_held(&self) -> bool {
        self.4 == self.0.len()
    }
    fn patch(&mut self, at: usize) {
        self.4 = NO_T;
        let rel = (self.0.len() - (at + 4)) as u32;
        self.0[at..at + 4].copy_from_slice(&rel.to_le_bytes());
    }
}

const CC_B: u8 = 0x2;
const CC_AE: u8 = 0x3;
const CC_E: u8 = 0x4;
const CC_NE: u8 = 0x5;
const CC_BE: u8 = 0x6;
const CC_A: u8 = 0x7;
const CC_NS: u8 = 0x9;
const CC_GE: u8 = 0xD;
const CC_G: u8 = 0xF;

fn reg(n: u8) -> usize {
    std::mem::offset_of!(Cpu, r) + 4 * (n as usize & 15)
}

fn sr_off() -> usize {
    std::mem::offset_of!(Cpu, sr)
}

/// SR.T = edx (0 or 1).
fn set_t(a: &mut Asm) {
    a.load(ECX, sr_off());
    a.alu_r(false, 4, ECX, !1);
    a.rr(0x09, ECX, EDX);
    a.store(sr_off(), ECX);
    a.4 = a.0.len();
}

/// The offset in `Cpu` of a system register an STS/LDS or STC/LDC moves without anything
/// else to it (not SR or FPSCR, whose writes are the interpreter's). FPUL's only condition
/// is the FPU enabled, which generated code runs with ([`inline`]).
fn plain_sys(reg: Sys) -> Option<usize> {
    Some(match reg {
        Sys::Gbr => offset_of!(Cpu, gbr),
        Sys::Vbr => offset_of!(Cpu, vbr),
        Sys::Ssr => offset_of!(Cpu, ssr),
        Sys::Spc => offset_of!(Cpu, spc),
        Sys::Sgr => offset_of!(Cpu, sgr),
        Sys::Dbr => offset_of!(Cpu, dbr),
        Sys::Mach => offset_of!(Cpu, mach),
        Sys::Macl => offset_of!(Cpu, macl),
        Sys::Pr => offset_of!(Cpu, pr),
        Sys::Bank(i) => offset_of!(Cpu, r_bank) + 4 * (i as usize & 7),
        Sys::Fpul => offset_of!(Cpu, fpul),
        Sys::Sr | Sys::Fpscr => return None,
    })
}

/// The offset in `Cpu` of FRn in FPSCR mode `mode` (its FR bit picks the bank).
fn fpr(mode: u32, n: u8) -> usize {
    offset_of!(Cpu, fp) + 4 * (16 * ((mode >> 21) & 1) as usize + (n as usize & 15))
}

/// The offset in `Cpu` of the pair DRn (even `n`) or XDn (odd: the other bank) in FPSCR
/// mode `mode`, as `Cpu::pair_get` picks it.
fn fpair(mode: u32, n: u8) -> usize {
    let fr = (mode >> 21) & 1;
    let (bank, i) = if n & 1 != 0 { (1 - fr, (n & 14) as usize) } else { (fr, (n & 14) as usize) };
    offset_of!(Cpu, fp) + 4 * (16 * bank as usize + i)
}

/// FPSCR's mode bits at instruction `i` of `b` (FSCHG and FRCHG followed through it).
fn mode_at(b: &Block, i: usize) -> u32 {
    b.ops[..i].iter().fold(b.fpscr, |f, &op| mode_after(op, f))
}

/// Whether `op`, at `pc` in FPSCR mode `mode`, runs inline (and then emit it, if `a`).
/// Blocks run only in privileged mode, and generated code only with SR.FD clear
/// ([`FastCore::run_compiled`]), so neither the privileged registers nor the FPU's
/// registers need a check.
fn inline(op: Op, pc: u32, mode: u32, a: Option<&mut Asm>) -> bool {
    use super::super::{Alu, ImmOp, Un};
    let mut scratch = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
    let a = a.unwrap_or(&mut scratch);
    match op {
        Op::Nop => {}
        Op::Fpu { op: fop, n, m } => match fop {
            FOp::FmovRR if mode & fpscr::SZ == 0 => {
                a.load(EAX, fpr(mode, m));
                a.store(fpr(mode, n), EAX);
            }
            FOp::FmovRR => {
                a.ld(true, RAX, RBX, fpair(mode, m) as i32);
                a.st(true, RBX, fpair(mode, n) as i32, RAX);
            }
            FOp::Fschg | FOp::Frchg => {
                let bit = if fop == FOp::Fschg { fpscr::SZ } else { fpscr::FR };
                a.alu_m(false, 6, RBX, offset_of!(Cpu, fpscr) as i32, bit as i32);
            }
            FOp::Fneg | FOp::Fabs => {
                a.load(EAX, fpr(mode, n));
                if fop == FOp::Fneg {
                    a.alu_r(false, 6, EAX, i32::MIN);
                } else {
                    a.alu_r(false, 4, EAX, i32::MAX);
                }
                a.store(fpr(mode, n), EAX);
            }
            FOp::Fldi0 | FOp::Fldi1 => {
                a.mov_imm(EAX, if fop == FOp::Fldi0 { 0 } else { 0x3F80_0000 });
                a.store(fpr(mode, n), EAX);
            }
            FOp::Fsts => {
                a.load(EAX, offset_of!(Cpu, fpul));
                a.store(fpr(mode, n), EAX);
            }
            FOp::Flds => {
                a.load(EAX, fpr(mode, m));
                a.store(offset_of!(Cpu, fpul), EAX);
            }
            _ => return false,
        },
        Op::StoreSys { reg: sys, n } => {
            let Some(o) = plain_sys(sys).or(matches!(sys, Sys::Sr).then(sr_off)) else { return false };
            a.load(EAX, o);
            a.store(reg(n), EAX);
        }
        Op::LoadSys { reg: sys, m } => {
            let Some(o) = plain_sys(sys) else { return false };
            a.load(EAX, reg(m));
            a.store(o, EAX);
        }
        Op::MovA { disp } => {
            a.mov_imm(EAX, (pc.wrapping_add(4) & !3).wrapping_add(disp));
            a.store(reg(0), EAX);
        }
        Op::Clrmac => {
            a.b(&[0x31, 0xC0]);
            a.store(offset_of!(Cpu, mach), EAX);
            a.store(offset_of!(Cpu, macl), EAX);
        }
        Op::Div0u => {
            // M, Q and T cleared.
            a.alu_m(false, 4, RBX, sr_off() as i32, !((sr::M | sr::Q | sr::T) as i32));
        }
        Op::Clrs | Op::Sets => {
            a.load(ECX, sr_off());
            if matches!(op, Op::Clrs) {
                a.alu_r(false, 4, ECX, !(sr::S as i32));
            } else {
                a.alu_r(false, 1, ECX, sr::S as i32);
            }
            a.store(sr_off(), ECX);
        }
        Op::Shad { n, m } | Op::Shld { n, m } => {
            // s >= 0: left by s & 31; else right by 32 - (s & 31), or all the way (SHAD: the
            // sign, SHLD: 0) when that is 32.
            let arith = matches!(op, Op::Shad { .. });
            a.load(EAX, reg(n));
            a.load(ECX, reg(m));
            a.b(&[0x85, 0xC9]); // test ecx, ecx
            let neg = a.jcc(0x8); // js
            a.alu_r(false, 4, ECX, 31);
            a.b(&[0xD3, 0xE0]); // shl eax, cl
            let done1 = a.jmp();
            a.patch(neg);
            a.alu_r(false, 4, ECX, 31);
            let all = a.jcc(CC_E);
            a.b(&[0xF7, 0xD9]); // neg ecx
            a.alu_r(false, 0, ECX, 32);
            a.b(&[0xD3, if arith { 0xF8 } else { 0xE8 }]); // sar/shr eax, cl
            let done2 = a.jmp();
            a.patch(all);
            if arith {
                a.shift(7, EAX, 31);
            } else {
                a.b(&[0x31, 0xC0]);
            }
            a.patch(done1);
            a.patch(done2);
            a.store(reg(n), EAX);
        }
        Op::Clrt | Op::Sett => {
            a.load(ECX, sr_off());
            a.alu_r(false, if matches!(op, Op::Clrt) { 4 } else { 1 }, ECX, if matches!(op, Op::Clrt) { !1 } else { 1 });
            a.store(sr_off(), ECX);
        }
        Op::Mov { n, m } => {
            a.load(EAX, reg(m));
            a.store(reg(n), EAX);
        }
        Op::MovI { n, imm } => {
            a.mov_imm(EAX, imm as u32);
            a.store(reg(n), EAX);
        }
        Op::AddI { n, imm } => {
            a.load(EAX, reg(n));
            a.alu_r(false, 0, EAX, imm);
            a.store(reg(n), EAX);
        }
        Op::CmpEqI { imm } => {
            a.load(EAX, reg(0));
            a.alu_r(false, 7, EAX, imm);
            a.setcc_edx(CC_E);
            set_t(a);
        }
        Op::AluI { op, imm } => {
            a.load(EAX, reg(0));
            match op {
                ImmOp::And => a.alu_r(false, 4, EAX, imm as i32),
                ImmOp::Or => a.alu_r(false, 1, EAX, imm as i32),
                ImmOp::Xor => a.alu_r(false, 6, EAX, imm as i32),
                ImmOp::Tst => {
                    // test al, imm (the immediate is eight bits, zero-extended)
                    a.b(&[0xA8, imm as u8]);
                    a.setcc_edx(CC_E);
                    set_t(a);
                    return true;
                }
            }
            a.store(reg(0), EAX);
        }
        Op::Alu { op, n, m } => {
            // a = Rn in eax, b = Rm in ecx.
            let cmp = |a: &mut Asm, cc: u8| {
                a.load(EAX, reg(n));
                a.load(ECX, reg(m));
                a.rr(0x39, EAX, ECX);
                a.setcc_edx(cc);
                set_t(a);
            };
            match op {
                Alu::Add | Alu::Sub | Alu::And | Alu::Or | Alu::Xor => {
                    let code = match op {
                        Alu::Add => 0x01,
                        Alu::Sub => 0x29,
                        Alu::And => 0x21,
                        Alu::Or => 0x09,
                        _ => 0x31,
                    };
                    a.load(EAX, reg(n));
                    a.load(ECX, reg(m));
                    a.rr(code, EAX, ECX);
                    a.store(reg(n), EAX);
                }
                Alu::Not | Alu::Neg => {
                    a.load(EAX, reg(m));
                    a.un(if op == Alu::Not { 2 } else { 3 }, EAX);
                    a.store(reg(n), EAX);
                }
                Alu::ExtUB | Alu::ExtUW | Alu::ExtSB | Alu::ExtSW => {
                    a.load(EAX, reg(m));
                    let x = match op {
                        Alu::ExtUB => 0xB6,
                        Alu::ExtUW => 0xB7,
                        Alu::ExtSB => 0xBE,
                        _ => 0xBF,
                    };
                    a.b(&[0x0F, x, 0xC0]);
                    a.store(reg(n), EAX);
                }
                Alu::SwapB => {
                    a.load(EAX, reg(m));
                    a.b(&[0x66, 0xC1, 0xC0, 0x08]);
                    a.store(reg(n), EAX);
                }
                Alu::SwapW => {
                    a.load(EAX, reg(m));
                    a.shift(0, EAX, 16);
                    a.store(reg(n), EAX);
                }
                Alu::Xtrct => {
                    // (Rm << 16) | (Rn >> 16)
                    a.load(EAX, reg(n));
                    a.load(ECX, reg(m));
                    a.shift(5, EAX, 16);
                    a.shift(4, ECX, 16);
                    a.rr(0x09, EAX, ECX);
                    a.store(reg(n), EAX);
                }
                Alu::CmpEq => cmp(a, CC_E),
                Alu::CmpHs => cmp(a, CC_AE),
                Alu::CmpGe => cmp(a, CC_GE),
                Alu::CmpHi => cmp(a, CC_A),
                Alu::CmpGt => cmp(a, CC_G),
                Alu::Tst => {
                    a.load(EAX, reg(n));
                    a.load(ECX, reg(m));
                    a.rr(0x85, EAX, ECX);
                    a.setcc_edx(CC_E);
                    set_t(a);
                }
                Alu::Addc | Alu::Subc | Alu::Negc => {
                    // In 64 bits: the result's low word, and T the carry (bit 32) or the
                    // borrow (the sign).
                    if op == Alu::Negc {
                        a.b(&[0x31, 0xC0]);
                    } else {
                        a.load(EAX, reg(n));
                    }
                    a.load(ECX, reg(m));
                    a.load(EDX, sr_off());
                    a.alu_r(false, 4, EDX, 1);
                    let code = if op == Alu::Addc { 0x01 } else { 0x29 };
                    a.rr64(code, RAX, RCX);
                    a.rr64(code, RAX, RDX);
                    a.store(reg(n), EAX);
                    a.b(&[0x48, 0x89, 0xC2]); // mov rdx, rax
                    a.b(&[0x48, 0xC1, 0xEA, if op == Alu::Addc { 32 } else { 63 }]); // shr rdx, k
                    if op == Alu::Addc {
                        a.alu_r(false, 4, EDX, 1);
                    }
                    set_t(a);
                }
                Alu::Div0s => {
                    // Q = Rn's sign, M = Rm's, T = Q ^ M.
                    a.load(EAX, reg(n));
                    a.load(ECX, reg(m));
                    a.load(EDX, sr_off());
                    a.shift(5, EAX, 31); // shr eax, 31
                    a.shift(5, ECX, 31); // shr ecx, 31
                    a.alu_r(false, 4, EDX, !((sr::M | sr::Q | sr::T) as i32));
                    a.b(&[0x8D, 0x34, 0x09]); // lea esi, [rcx + rcx] (M at bit 1)
                    a.rr(0x09, ESI, EAX); // or esi, eax (Q at bit 0)
                    a.shift(4, ESI, 8); // shl esi, 8 (Q bit 8, M bit 9)
                    a.rr(0x31, EAX, ECX); // xor eax, ecx (T)
                    a.rr(0x09, EDX, ESI);
                    a.rr(0x09, EDX, EAX);
                    a.store(sr_off(), EDX);
                }
                Alu::Div1 => {
                    // One step of non-restoring division ([`Cpu::div1`]), with no branch (Q
                    // = M changes from step to step with the dividend's bits): with d = (Q =
                    // M), Rm is subtracted (d) or added as the sum (Rn << 1 | T) + (Rm ^ -d)
                    // + d, whose carry out C is the manual's carry exclusive-or d; then
                    // with `top` the bit shifted out, Q = C ^ d ^ top ^ M, and T = (Q = M) =
                    // !(C ^ d ^ top). Rm is read before the shift (n = m too: measured).
                    a.load(EAX, reg(n));
                    a.load(ECX, reg(m));
                    a.load(EDX, sr_off());
                    // d: esi = !(sr >> 1 ^ sr) >> 8 & 1
                    a.b(&[0x89, 0xD6]); // mov esi, edx
                    a.shift(5, ESI, 1); // shr esi, 1
                    a.rr(0x31, ESI, EDX); // xor esi, edx
                    a.un(2, ESI); // not esi
                    a.shift(5, ESI, 8); // shr esi, 8
                    a.alu_r(false, 4, ESI, 1); // and esi, 1
                    // Rm ^ -d
                    a.b(&[0x89, 0xF7]); // mov edi, esi
                    a.un(3, EDI); // neg edi
                    a.rr(0x31, ECX, EDI); // xor ecx, edi
                    // eax = Rn << 1 | T, CF = top; edi = -top
                    a.b(&[0x0F, 0xBA, 0xE2, 0x00]); // bt edx, 0
                    a.b(&[0xD1, 0xD0]); // rcl eax, 1
                    a.b(&[0x19, 0xFF]); // sbb edi, edi
                    // eax += ecx + d, CF = C
                    a.b(&[0x0F, 0xBA, 0xE6, 0x00]); // bt esi, 0
                    a.b(&[0x11, 0xC8]); // adc eax, ecx
                    a.store(reg(n), EAX);
                    // ecx = C ^ top ^ d
                    a.b(&[0x19, 0xC9]); // sbb ecx, ecx
                    a.rr(0x31, ECX, EDI); // xor ecx, edi
                    a.un(3, ECX); // neg ecx
                    a.rr(0x31, ECX, ESI); // xor ecx, esi
                    // Q = ecx ^ M at bit 8; T = ecx ^ 1
                    a.b(&[0x89, 0xD0]); // mov eax, edx
                    a.shift(5, EAX, 1); // shr eax, 1 (M at bit 8)
                    a.alu_r(false, 4, EAX, sr::Q as i32);
                    a.b(&[0x89, 0xCE]); // mov esi, ecx
                    a.shift(4, ESI, 8); // shl esi, 8
                    a.rr(0x31, EAX, ESI); // xor eax, esi
                    a.alu_r(false, 6, ECX, 1); // xor ecx, 1
                    a.alu_r(false, 4, EDX, !((sr::Q | sr::T) as i32));
                    a.rr(0x09, EDX, EAX);
                    a.rr(0x09, EDX, ECX);
                    a.store(sr_off(), EDX);
                }
                Alu::MulL => {
                    a.load(EAX, reg(n));
                    a.ins(false, &[0x0F, 0xAF], EAX, Rm::M(RBX, reg(m) as i32), &[]);
                    a.store(offset_of!(Cpu, macl), EAX);
                }
                Alu::MulUW | Alu::MulSW => {
                    let x = if op == Alu::MulUW { 0xB7 } else { 0xBF };
                    a.ins(false, &[0x0F, x], EAX, Rm::M(RBX, reg(n) as i32), &[]);
                    a.ins(false, &[0x0F, x], ECX, Rm::M(RBX, reg(m) as i32), &[]);
                    a.b(&[0x0F, 0xAF, 0xC1]); // imul eax, ecx
                    a.store(offset_of!(Cpu, macl), EAX);
                }
                Alu::DmulU | Alu::DmulS => {
                    a.load(EAX, reg(n));
                    a.ins(false, &[0xF7], if op == Alu::DmulU { 4 } else { 5 }, Rm::M(RBX, reg(m) as i32), &[]);
                    a.store(offset_of!(Cpu, macl), EAX);
                    a.store(offset_of!(Cpu, mach), EDX);
                }
                _ => return false,
            }
        }
        Op::Un { op, n } => match op {
            Un::Dt => {
                a.load(EAX, reg(n));
                a.alu_r(false, 5, EAX, 1);
                a.setcc_edx(CC_E);
                a.store(reg(n), EAX);
                set_t(a);
            }
            Un::Shll | Un::Shal | Un::Shlr | Un::Shar | Un::Rotl | Un::Rotr => {
                let digit = match op {
                    Un::Shll | Un::Shal => 4,
                    Un::Shlr => 5,
                    Un::Shar => 7,
                    Un::Rotl => 0,
                    _ => 1,
                };
                // The bit shifted out (or rotated round) is T: the host's carry.
                a.load(EAX, reg(n));
                a.shift(digit, EAX, 1);
                a.setcc_edx(CC_C);
                a.store(reg(n), EAX);
                set_t(a);
            }
            Un::Rotcl | Un::Rotcr => {
                // Through T: the host's carry (bt edx, 0; rcl or rcr eax, 1).
                a.load(EAX, reg(n));
                a.load(EDX, sr_off());
                a.b(&[0x0F, 0xBA, 0xE2, 0x00]);
                a.b(&[0xD1, if op == Un::Rotcl { 0xD0 } else { 0xD8 }]);
                a.setcc_edx(CC_C);
                a.store(reg(n), EAX);
                set_t(a);
            }
            Un::Shll2 | Un::Shlr2 | Un::Shll8 | Un::Shlr8 | Un::Shll16 | Un::Shlr16 => {
                let (digit, k) = match op {
                    Un::Shll2 => (4, 2),
                    Un::Shlr2 => (5, 2),
                    Un::Shll8 => (4, 8),
                    Un::Shlr8 => (5, 8),
                    Un::Shll16 => (4, 16),
                    _ => (5, 16),
                };
                a.load(EAX, reg(n));
                a.shift(digit, EAX, k);
                a.store(reg(n), EAX);
            }
            Un::CmpPz | Un::CmpPl => {
                a.load(EAX, reg(n));
                if op == Un::CmpPz {
                    a.rr(0x85, EAX, EAX);
                    a.setcc_edx(CC_NS);
                } else {
                    a.alu_r(false, 7, EAX, 0);
                    a.setcc_edx(CC_G);
                }
                set_t(a);
            }
            Un::Movt => {
                a.load(EAX, sr_off());
                a.alu_r(false, 4, EAX, 1);
                a.store(reg(n), EAX);
            }
            _ => return false,
        },
        _ => return false,
    }
    true
}
const CC_C: u8 = CC_B;

/// The cache mode the inline hit path handles: on, copy-back, no RAM mode, no OIX.
pub(super) fn hit_mode(ccr: u32) -> bool {
    ccr & (ccr::OCE | ccr::CB | ccr::ORA | ccr::OIX) == ccr::OCE | ccr::CB
}

/// The cache in RAM mode (`CCR.ORA`), as the inline paths for it take it: on, half of it RAM
/// at 0x7C000000-0x7FFFFFFF and the other half a cache of 256 lines.
pub(super) fn ora_mode(ccr: u32) -> bool {
    ccr & (ccr::OCE | ccr::ORA | ccr::OIX) == ccr::OCE | ccr::ORA
}

/// The operand cache's line whose number is in ecx, in rdx.
/// The line of the address in eax among those the inline hit path looks in
/// ([`Ctx::oc_hit`]), in rdx, and whether it holds the address: flags of a compare of the
/// address from bit 10 up with the line's key ([`Line::key`]: equal only for an address in
/// P1 whose line is valid with its tag).
fn hit_line<P: PhysMem>(a: &mut Asm, size: u32) {
    const { assert!(std::mem::size_of::<Line>() == 64) };
    // mov ecx, eax; and ecx, 0x3FE0 (the line a >> 5 & 0x1FF, times 32)
    a.b(&[0x89, 0xC1, 0x81, 0xE1, 0xE0, 0x3F, 0, 0]);
    a.ld(true, RDX, R12, offset_of!(Ctx<P>, oc_hit) as i32);
    // lea rdx, [rdx + rcx*2]; mov ecx, eax
    a.b(&[0x48, 0x8D, 0x14, 0x4A, 0x89, 0xC1]);
    // The address from bit 10 up, with the bits that an access of `size` bytes must have
    // clear above them (no key has any there, so an address not aligned hits nothing):
    // ror ecx, k; shr ecx, 10 - k
    let k = size.trailing_zeros() as u8;
    if k != 0 {
        a.b(&[0xC1, 0xC9, k]);
    }
    a.b(&[0xC1, 0xE9, 10 - k]);
    // cmp ecx, [rdx + key]
    a.ins(false, &[0x3B], ECX, Rm::M(RDX, offset_of!(Line, key) as i32), &[]);
}

/// A load or store the hit path handles: a store or a load of `size` bytes, its address
/// the 32 bits at `base` in `Cpu` (or the constant `abs`) plus R0 (`r0`) or `disp`, the
/// data at `data` in `Cpu` (a general or system register), and the base register
/// post-incremented or pre-decremented.
struct Mem {
    store: bool,
    size: u32,
    base: usize,
    abs: Option<u32>,
    r0: bool,
    disp: u32,
    data: usize,
    inc: bool,
    dec: bool,
}

fn mem_form(op: Op, pc: u32, mode: u32) -> Option<Mem> {
    use super::super::Sz;
    let size = |sz: Sz| match sz {
        Sz::B => 1,
        Sz::W => 2,
        Sz::L => 4,
    };
    let m0 = Mem { store: false, size: 0, base: 0, abs: None, r0: false, disp: 0, data: 0, inc: false, dec: false };
    let gbr = offset_of!(Cpu, gbr);
    Some(match op {
        Op::Load { sz, n, m } => Mem { size: size(sz), base: reg(m), data: reg(n), ..m0 },
        Op::LoadInc { sz, n, m } if n != m => Mem { size: size(sz), base: reg(m), data: reg(n), inc: true, ..m0 },
        Op::LoadDisp { sz, n, m, disp } => Mem { size: size(sz), base: reg(m), data: reg(n), disp, ..m0 },
        Op::LoadR0 { sz, n, m } => Mem { size: size(sz), base: reg(m), data: reg(n), r0: true, ..m0 },
        Op::LoadGbr { sz, disp } => Mem { size: size(sz), base: gbr, data: reg(0), disp, ..m0 },
        Op::LoadPc { sz, n, disp } => {
            let pc4 = pc.wrapping_add(4);
            let base = if sz == Sz::L { pc4 & !3 } else { pc4 };
            Mem { size: size(sz), abs: Some(base.wrapping_add(disp)), data: reg(n), ..m0 }
        }
        Op::LoadSysInc { reg: sys, m } => Mem { size: 4, base: reg(m), data: plain_sys(sys)?, inc: true, ..m0 },
        Op::Store { sz, n, m } => Mem { store: true, size: size(sz), base: reg(n), data: reg(m), ..m0 },
        Op::StoreDec { sz, n, m } => Mem { store: true, size: size(sz), base: reg(n), data: reg(m), dec: true, ..m0 },
        Op::StoreDisp { sz, n, m, disp } => Mem { store: true, size: size(sz), base: reg(n), data: reg(m), disp, ..m0 },
        Op::StoreR0 { sz, n, m } => Mem { store: true, size: size(sz), base: reg(n), data: reg(m), r0: true, ..m0 },
        Op::StoreGbr { sz, disp } => Mem { store: true, size: size(sz), base: gbr, data: reg(0), disp, ..m0 },
        Op::StoreSysDec { reg: sys, n } => {
            let data = plain_sys(sys).or(matches!(sys, Sys::Sr).then(sr_off))?;
            Mem { store: true, size: 4, base: reg(n), data, dec: true, ..m0 }
        }
        // FMOV.S (SZ = 0): n is the FP register of a load and the address register of a
        // store, m the other way round.
        // With SZ = 1 a pair, 8 bytes (DRn, or XDn for an odd n).
        Op::Fpu { op: fop, n, m } => {
            let (size, at) = if mode & fpscr::SZ == 0 { (4, fpr as fn(u32, u8) -> usize) } else { (8, fpair as fn(u32, u8) -> usize) };
            let m0 = Mem { size, ..m0 };
            match fop {
                FOp::FmovLoad => Mem { base: reg(m), data: at(mode, n), ..m0 },
                FOp::FmovLoadInc => Mem { base: reg(m), data: at(mode, n), inc: true, ..m0 },
                FOp::FmovLoadR0 => Mem { base: reg(m), data: at(mode, n), r0: true, ..m0 },
                FOp::FmovStore => Mem { store: true, base: reg(n), data: at(mode, m), ..m0 },
                FOp::FmovStoreDec => Mem { store: true, base: reg(n), data: at(mode, m), dec: true, ..m0 },
                FOp::FmovStoreR0 => Mem { store: true, base: reg(n), data: at(mode, m), r0: true, ..m0 },
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// Whether `b`'s branch is compiled: one that touches only the registers (not RTE, whose
/// slot runs with SSR as SR); its slot, if it has one, is any the block holds.
pub(super) fn branch_compiled(b: &Block) -> bool {
    let Some(br) = b.br else { return false };
    let ok = matches!(
        b.ops[br],
        Op::Bt { .. } | Op::Bf { .. } | Op::BtS { .. } | Op::BfS { .. } | Op::Bra { .. } | Op::Bsr { .. } | Op::Braf { .. } | Op::Bsrf { .. } | Op::Jmp { .. } | Op::Jsr { .. } | Op::Rts
    );
    ok
}

/// Whether instruction `i` of `b` runs inline (or with its hit path inline): the branch
/// and its slot only if [`branch_compiled`] (else the helper keeps their bookkeeping).
fn runs_inline(b: &Block, i: usize) -> bool {
    if b.br.is_some_and(|br| i >= br) {
        return branch_compiled(b);
    }
    let (pc, mode) = (b.pc.wrapping_add(2 * i as u32), mode_at(b, i));
    inline(b.ops[i], pc, mode, None) || mem_form(b.ops[i], pc, mode).is_some() || fpu_direct_op(b.ops[i]) || matches!(b.ops[i], Op::Pref { .. }) || pure_op(b.ops[i])
}

/// Whether `op` works on the general registers and T, S, Q and M alone (no memory, no
/// exception, no other state): what of those is not generated inline is one call
/// ([`pure_direct`]), not the helper's step.
fn pure_op(op: Op) -> bool {
    use super::super::Un;
    match op {
        Op::Alu { .. } => true,
        Op::Un { op, .. } => op != Un::Tas,
        _ => false,
    }
}

/// The instruction `w`, one [`pure_op`] says works on the registers alone.
extern "C" fn pure_direct<P: PhysMem>(ctx: *mut Ctx<P>, w: u32) {
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (cpu, bus) = unsafe { (&mut *c.cpu, &mut *c.bus) };
    // (No bus access is made, and its PC is not looked at.)
    let _ = cpu.exec(bus, decode_cached(w as u16), 0);
}

/// A call of [`pure_direct`] for the instruction `w`.
fn pure_call<P: PhysMem>(a: &mut Asm, w: u16) {
    // mov rdi, r12; mov esi, w; mov rax, pure_direct; call rax
    a.b(&[0x4C, 0x89, 0xE7, 0xBE]);
    a.d32(w as u32);
    a.b(&[0x48, 0xB8]);
    a.b(&(pure_direct::<P> as *const () as u64).to_le_bytes());
    a.b(&[0xFF, 0xD0]);
}

/// Offsets into the context, the run and the rest of the machine.
fn run_off<P: PhysMem>(f: usize) -> i32 {
    (offset_of!(Ctx<P>, run) + f) as i32
}

/// Count instruction `off` (issued `off` cycles after the entry's last issue, which
/// `r14` holds the base and the holds of): a step unless it is a taken branch's slot, its
/// fetch and its instruction; and the fetch history's record of its issue.
/// Count instruction `off` (issued `off` cycles after the entry's last issue): the fetch
/// history's record of its issue. Its step, fetch and instruction are counted by the way
/// out (constants of the way) or, for the instructions before a helper, by the helper.
fn count(a: &mut Asm, off: u32) {
    a.push(off);
}

impl Asm {
    /// The history's record of an issue `off` cycles after the clock's base (r14), at the
    /// next free place after r13.
    fn push(&mut self, off: u32) {
        self.lea(RAX, R14, off as i32);
        self.st(true, R13, 8 * self.1, RAX);
        self.1 += 1;
    }

    /// r13 past the records written.
    fn flush_hist(&mut self) {
        if self.1 > 0 {
            self.alu_r(true, 0, R13, 8 * self.1);
            self.1 = 0;
        }
    }
}

impl Asm {
    /// The helper call for instruction `i`: the ring to the context and back, the clock
    /// reloaded (the helper may have held the bus); leaves the function if the helper says
    /// so (`exits`).
    /// The operand-cache hits generated code has counted in r15 since it last did this,
    /// added to the bus's count (which the performance counters are read from): before
    /// anything that may read it, and on the way out.
    fn flush_hits<P: PhysMem>(&mut self) {
        let stats = offset_of!(CacheBus<P>, stats);
        let fast = offset_of!(FastCore, stats);
        self.ld(true, RSI, R12, offset_of!(Ctx<P>, bus) as i32);
        // mov rcx, r15; shr rcx, 32; mov edx, r15d: the stores' hits, and all of them
        self.b(&[0x4C, 0x89, 0xF9, 0x48, 0xC1, 0xE9, 0x20, 0x44, 0x89, 0xFA]);
        self.ins(true, &[0x01], RDX, Rm::M(RSI, (stats + offset_of!(Stats, oc_hits)) as i32), &[]);
        self.ins(true, &[0x01], RCX, Rm::M(RSI, (stats + offset_of!(Stats, oc_store_hits)) as i32), &[]);
        self.b(&[0x45, 0x31, 0xFF]); // xor r15d, r15d
        // ebp: the counts of the ways out taken since ([`way_counts`]).
        const { assert!(COUNT_BITS == 10) };
        // mov edx, ebp; and edx, 0x3FF (the instructions); mov ecx, ebp; shr ecx, 10;
        // and ecx, 0x3FF; add rcx, rdx (their fetches: instruction-cache hits)
        self.b(&[0x89, 0xEA, 0x81, 0xE2, 0xFF, 0x03, 0, 0, 0x89, 0xE9, 0xC1, 0xE9, 0x0A, 0x81, 0xE1, 0xFF, 0x03, 0, 0, 0x48, 0x01, 0xD1]);
        self.ins(true, &[0x01], RCX, Rm::M(RSI, (stats + offset_of!(Stats, ic_hits)) as i32), &[]);
        // The run's count of instructions is the CPU's as the block in hand began.
        self.ins(true, &[0x01], RDX, Rm::M(R12, run_off::<P>(offset_of!(Run, insns0))), &[]);
        self.ld(true, RDI, R12, offset_of!(Ctx<P>, core) as i32);
        self.ins(true, &[0x01], RDX, Rm::M(RDI, (fast + offset_of!(FastStats, instructions)) as i32), &[]);
        // shr ebp, 20: the steps, to the quiet run's count and off what it has left
        self.b(&[0xC1, 0xED, 0x14]);
        self.ld(true, RCX, R12, offset_of!(Ctx<P>, n) as i32);
        self.ins(true, &[0x01], RBP, Rm::M(RCX, 0), &[]);
        self.ins(true, &[0x29], RBP, Rm::M(R12, offset_of!(Ctx<P>, room) as i32), &[]);
        self.b(&[0x31, 0xED]); // xor ebp, ebp
    }

    /// Before a call into Rust: the run's clock base from the clock (r14 is the base plus
    /// the holds; chains move r14 alone), and the counts kept in registers. Leaves rax.
    fn settle<P: PhysMem>(&mut self) {
        self.set_base::<P>();
        self.flush_hits::<P>();
    }

    /// The run's clock base from the clock: mov rcx, r14; sub rcx, [run.held]; mov
    /// [run.base], rcx.
    fn set_base<P: PhysMem>(&mut self) {
        self.b(&[0x4C, 0x89, 0xF1]);
        self.ins(true, &[0x2B], RCX, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
        self.st(true, R12, run_off::<P>(offset_of!(Run, base)), RCX);
    }

    fn call_helper<P: PhysMem>(&mut self, i: usize, helper: usize, exits: &mut Vec<usize>) {
        self.flush_hist();
        self.settle::<P>();
        self.st(true, R12, offset_of!(Ctx<P>, ring) as i32, R13);
        // mov rdi, r12; mov esi, i; mov edx, si; mov rax, helper; call rax; test eax, eax;
        // jnz out
        self.b(&[0x4C, 0x89, 0xE7, 0xBE]);
        self.d32(i as u32);
        self.b(&[0xBA]);
        self.d32(self.2);
        self.b(&[0x48, 0xB8]);
        self.b(&(helper as u64).to_le_bytes());
        self.b(&[0xFF, 0xD0, 0x85, 0xC0]);
        exits.push(self.jcc(CC_NE));
        self.ld(true, R13, R12, offset_of!(Ctx<P>, ring) as i32);
        self.ld(true, R14, R12, run_off::<P>(offset_of!(Run, base)));
        self.ins(true, &[0x03], R14, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
    }
}

/// Instruction `i`, a load or store of form `f`: the operand cache's hit path, or a store
/// queue's, inline; the helper else.
#[allow(clippy::too_many_arguments)]
fn mem_op<P: PhysMem>(a: &mut Asm, cold: &mut Cold, f: &Mem, i: usize, last: bool, s: &Sched, helper: usize, exits: &mut Vec<usize>, tail: Option<&Tail>, links: &mut Vec<LocalLink>) {
    debug_assert!(last || tail.is_none());
    // (An instruction timed as making no access, [`super::Block::p4`], is the helper's too:
    // it finds out whether that holds.)
    if (s.xmask | s.noacc) >> i & 1 != 0 {
        a.call_helper::<P>(i, helper, exits);
        return;
    }
    // Both paths start and end with every record written and r13 past them.
    a.flush_hist();
    // The address, in eax.
    match f.abs {
        Some(v) => a.mov_imm(EAX, v),
        None => a.load(EAX, f.base),
    }
    if f.r0 {
        a.load(ECX, reg(0));
        a.rr(0x01, EAX, ECX);
    } else if f.disp != 0 {
        a.alu_r(false, 0, EAX, f.disp as i32);
    }
    if f.dec {
        a.alu_r(false, 5, EAX, f.size as i32);
    }
    let bus_stats = offset_of!(CacheBus<P>, stats) as i32;
    // The base register's update (after the data is read or stored).
    let update = |a: &mut Asm| {
        if f.dec || f.inc {
            a.load(EDI, f.base);
            a.alu_r(false, if f.dec { 5 } else { 0 }, EDI, f.size as i32);
            a.store(f.base, EDI);
        }
    };
    // An address in P1 whose line (((a >> 13) & 1) * 256 + ((a >> 5) & 0xFF), which is
    // a >> 5 & 0x1FF) holds it, the cache in the mode handled.
    hit_line::<P>(a, f.size);
    let other = a.jcc(CC_NE);
    // Nothing in flight at the issue cycle (in rsi: its constant offset from the clock):
    // settle <= the issue cycle.
    a.lea(RSI, R14, s.off[i] as i32);
    a.ins(true, &[0x3B], RSI, Rm::M(R12, offset_of!(Ctx<P>, settle_at) as i32), &[]);
    let unsettled = a.jcc(CC_B);
    let settled = a.here();
    // (Within a byte's displacement of the line's start.)
    let data = offset_of!(Line, data) as u8;
    // The hit: the line in rdx, the address in eax. `ram`: the line is RAM (`CCR.ORA`),
    // where nothing is counted or marked. `issue`: the issue cycle is in rsi.
    let hit = |a: &mut Asm, ram: bool, issue: bool| {
    // The data: offset in the line in eax.
    a.b(&[0x83, 0xE0, 0x1F]);
    if f.store {
        a.ld(f.size == 8, RCX, RBX, f.data as i32);
        match f.size {
            1 => a.b(&[0x88, 0x4C, 0x02, data]),
            2 => a.b(&[0x66, 0x89, 0x4C, 0x02, data]),
            4 => a.b(&[0x89, 0x4C, 0x02, data]),
            _ => a.b(&[0x48, 0x89, 0x4C, 0x02, data]),
        }
        if !ram {
            a.mov_mi8(RDX, offset_of!(Line, dirty) as i32, 1);
            // A store's hit, counted in r15 ([`Asm::flush_hits`]).
            a.ins(true, &[0x03], R15, Rm::M(R12, offset_of!(Ctx<P>, store_hit) as i32), &[]);
        }
        update(a);
    } else {
        match f.size {
            1 => a.b(&[0x0F, 0xBE, 0x4C, 0x02, data]),
            2 => a.b(&[0x0F, 0xBF, 0x4C, 0x02, data]),
            4 => a.b(&[0x8B, 0x4C, 0x02, data]),
            _ => a.b(&[0x48, 0x8B, 0x4C, 0x02, data]),
        }
        update(a);
        a.st(f.size == 8, RBX, f.data as i32, RCX);
        if !ram {
            // A hit, counted in r15 ([`Asm::flush_hits`]).
            a.b(&[0x49, 0xFF, 0xC7]); // inc r15
        }
    }
    if issue {
        a.st(true, R13, 8 * a.1, RSI);
        a.1 += 1;
    } else {
        count(a, s.off[i]);
    }
    a.flush_hist();
    };
    hit(a, false, true);
    // The rest is out of the way ([`Cold`]): what follows here is the next instruction.
    let cont = a.here();
    let Cold { a: c, into, back, exits: cexits, marks, to } = cold;
    marks.push((c.0.len(), "cold mem unsettled".to_string()));
    let mut done = Vec::new();
    // A hit with a fill not settled waits only for a word of the line that is filling, or
    // if it comes the cycle after the fill's first pair ([`Bsc::hit`]: on the bus two
    // cycles after its issue, in rsi): any other is the hit above. The bus's facts are
    // by its settle cycle.
    into.push((unsettled, c.0.len()));
    c.ld(true, RCX, R12, offset_of!(Ctx<P>, settle) as i32);
    c.b(&[0x89, 0xC7, 0x81, 0xE7, 0xE0, 0xFF, 0xFF, 0x1F]); // mov edi, eax; and edi, 0x1FFFFFE0
    c.ins(false, &[0x3B], RDI, Rm::M(RCX, Bsc::LINE_FROM_SETTLE), &[]);
    let filling = c.jcc(CC_E);
    c.lea(RDI, RSI, 1);
    c.ins(true, &[0x3B], RDI, Rm::M(RCX, Bsc::FIRST_FROM_SETTLE), &[]);
    let after = c.jcc(CC_E);
    back.push((c.jmp(), settled));
    // The wait, where the block goes on after it, by the shared piece for it
    // ([`Code::waits`]); the block's last instruction's is `hit_wait`'s (it gives a wait
    // there to the helper).
    let wait = |c: &mut Asm, back: &mut Vec<(usize, usize)>, piece: usize| {
        if !last {
            // mov r8d, the last issue's offset; mov r9, the piece; call r9; je the hit
            c.b(&[0x41, 0xB8]);
            c.d32(s.last);
            c.b(&[0x49, 0xB9]);
            c.b(&(piece as u64).to_le_bytes());
            c.b(&[0x41, 0xFF, 0xD1]);
            back.push((c.jcc(CC_E), settled));
        }
    };
    c.patch(filling);
    let waits = c.3;
    wait(c, back, waits.1);
    let on = c.jmp();
    c.patch(after);
    wait(c, back, waits.0);
    c.patch(on);
    // A fill not settled, a miss, or an address the path above is not for: by the shared
    // piece ([`Code::mem`], `mem_other`), which moves the data too and writes the history's
    // record; what is left here is what it is told (each of these pieces was 550 bytes
    // more when it did that itself, and they run often enough to crowd the host's
    // instruction cache). mov esi, the place and the size; mov ecx, si; mov r8d, the
    // issue's offset and the last issue's; mov r9d, where the data and the base are
    marks.push((c.0.len(), "cold mem other".to_string()));
    into.push((other, c.0.len()));
    // (A store to a store queue, 0xE0000000-0xE3FFFFFF, first: further down. mov ecx,
    // eax; shr ecx, 26; cmp ecx, 0x38)
    let queue = f.store.then(|| {
        c.b(&[0x89, 0xC1, 0xC1, 0xE9, 0x1A, 0x83, 0xF9, 0x38]);
        c.jcc(CC_E)
    });
    let general = c.0.len();
    assert!(s.off[i] < 1 << 16 && s.last < 1 << 16 && f.data < 1 << 14 && f.base < 1 << 14);
    c.b(&[0xBE]);
    c.d32(site(i, s, last, f.store) | f.size << 18 | if tail.is_some() { TAIL } else { 0 });
    c.b(&[0xB9]);
    c.d32(c.2);
    c.b(&[0x41, 0xB8]);
    c.d32(s.off[i] | s.last << 16);
    c.b(&[0x41, 0xB9]);
    c.d32(f.data as u32 | (f.base as u32) << 14 | (f.inc as u32) << 28 | (f.dec as u32) << 29);
    c.b(&[0xE8]);
    to.push((c.0.len(), c.3.2));
    c.d32(0);
    let declined = c.jcc(CC_NE);
    match tail {
        // The block's last instruction: its way out from here ([`Tail`]).
        Some(t) => {
            if t.taken {
                c.mov_mi8(R12, run_off::<P>(offset_of!(Run, taken)), 0);
            }
            exit::<P>(c, t.w, None, t.next, t.fetch, t.k, t.steps, links);
            links.last_mut().expect("the way out").cold = true;
        }
        None => done.push(c.jmp()),
    }
    marks.push((c.0.len(), "cold mem helper".to_string()));
    c.patch(declined);
    if tail.is_some() {
        // Done by the piece itself, with the bus not told: the block's own way out.
        c.b(&[0x83, 0xF8, 0x03]); // cmp eax, 3
        done.push(c.jcc(CC_E));
    }
    c.call_helper::<P>(i, helper, cexits);
    done.push(c.jmp());
    if let Some(queue) = queue {
        // A store to a store queue that need not wait for a flush of its queue: the queue
        // that bit 5 picks has its flush over by the issue cycle (`Bsc::sq_store` holds
        // it until two cycles after, the bus's time two before). Here, since a block that
        // fills a queue does little else. An address not aligned is not for here.
        marks.push((c.0.len(), "cold mem queue".to_string()));
        c.patch(queue);
        let mut not = Vec::new();
        if f.size > 1 {
            c.b(&[0xA8, f.size as u8 - 1]); // test al, size - 1
            not.push(c.jcc(CC_NE));
        }
        c.b(&[0x89, 0xC1, 0xC1, 0xE9, 0x05, 0x83, 0xE1, 0x01]); // mov ecx, eax; shr ecx, 5; and ecx, 1
        c.ld(true, RSI, R12, offset_of!(Ctx<P>, sq_done) as i32);
        c.lea(RDX, R14, s.off[i] as i32);
        c.b(&[0x48, 0x39, 0x14, 0xCE]); // cmp [rsi + rcx*8], rdx
        not.push(c.jcc(CC_A));
        c.b(&[0x83, 0xE0, 0x3F]); // and eax, 63: the queue and the offset in it
        c.ld(true, RSI, R12, offset_of!(Ctx<P>, sq) as i32);
        // A pair (FMOV with SZ = 1) is one store: aligned, so both words in the one queue.
        c.ld(f.size == 8, RCX, RBX, f.data as i32);
        match f.size {
            1 => c.b(&[0x88, 0x0C, 0x06]),
            2 => c.b(&[0x66, 0x89, 0x0C, 0x06]),
            4 => c.b(&[0x89, 0x0C, 0x06]),
            _ => c.b(&[0x48, 0x89, 0x0C, 0x06]),
        }
        c.ld(true, RSI, R12, offset_of!(Ctx<P>, bus) as i32);
        c.alu_m(true, 0, RSI, bus_stats + (offset_of!(Stats, p4) + 8) as i32, 1);
        update(c);
        count(c, s.off[i]);
        c.flush_hist();
        done.push(c.jmp());
        for j in not {
            c.0[j..j + 4].copy_from_slice(&((general as i64 - (j as i64 + 4)) as i32).to_le_bytes());
        }
    }
    back.extend(done.into_iter().map(|j| (j, cont)));
}

/// A PREF by instruction `i` of `a` that is not a hit to pass over: one that flushes a store
/// queue, or misses a line of system RAM (the cache in the mode [`hit_mode`]). What
/// [`FastCore::one`] and the helper after it do for the instruction. 0: done, generated
/// code goes on (its record at the issue cycle, the clock with any wait after it, and out
/// if `bail` is set); 2: nothing done, the helper's (anything else, and the block's last
/// instruction, whose wait the way out's time would not see).
pub(super) extern "C" fn pref_slow<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    let r = pref_slow_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}

#[inline(always)]
fn pref_slow_step<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    use super::super::cache::sq;
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, q, n) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.q, &mut *c.n) };
    let (i, len, last, _) = site_of(what);
    // (With translation on a store queue goes where the UTLB says: the helper's.)
    if last != 0 || (bus.mmu_on() && sq::contains(a)) {
        return 2;
    }
    if !sq::contains(a) {
        let line = (a >> 5 & 0x1FF) as usize;
        let hit = bus.oc[line].valid && bus.oc[line].tag == (a >> 10) & 0x7_FFFF;
        if a >> 29 != 4 || c.hit_ok == 0 || hit || !bus.ram_miss(line, a) {
            return 2;
        }
    }
    let off = off as u64;
    let now = c.run.base + off + c.run.held;
    bus.set_time(now);
    bus.cache_op(super::super::CacheOp::Pref, a);
    c.run.held += bus.take_hold() as u64;
    (c.run.last_now, c.run.last_set) = (now, true);
    c.run.dl = bus.mem.next_event().unwrap_or(u64::MAX);
    // The counts as after a helper's step.
    (c.run.steps, c.run.fetches) = (i as u64 + 1, i as u64 + 1);
    // (With the ways' counts still in rbp: their instructions and steps.)
    let (instrs, steps) = pending(c.pend);
    cpu.insns = c.run.insns0 + instrs + i as u64 + 1;
    // A flush that wrote outside memory: the step boundary's check, as the helper makes it.
    if bus.mem.io_writes() != q.io {
        c.run.io = true;
        if *n + steps + c.run.steps < q.max && resume_io(cpu, bus, q, c.run.base + off + c.run.held) {
            c.run.io = false;
        }
    }
    if c.deadline != 0 {
        c.deadline = c.chain_deadline(q, pending(c.pend).1);
    }
    if !clear_ahead_at(&c.run, q, *n + steps, end, len) {
        c.run.is(core, si);
        c.run.i = i as usize + 1;
        c.bail = 1;
    }
    0
}

/// PREF: nothing to do for a line of P1 already in the cache (the usual case in a loop
/// that prefetches ahead); a store queue's flush and a miss in RAM by [`pref_slow`]; the
/// helper's otherwise.
fn pref_op<P: PhysMem>(a: &mut Asm, cold: &mut Cold, n: u8, i: usize, last: bool, s: &Sched, helper: usize, exits: &mut Vec<usize>) {
    if (s.xmask | s.noacc) >> i & 1 != 0 {
        a.call_helper::<P>(i, helper, exits);
        return;
    }
    a.flush_hist();
    let mut slow = Vec::new();
    a.load(EAX, reg(n));
    // An address in P1 whose line holds it, the cache in the mode handled (as in
    // `mem_op`).
    hit_line::<P>(a, 1);
    slow.push(a.jcc(CC_NE));
    count(a, s.off[i]);
    a.flush_hist();
    // The rest is out of the way ([`Cold`]).
    let cont = a.here();
    let Cold { a: c, into, back, exits: cexits, marks, .. } = cold;
    let at = c.0.len();
    marks.push((at, "cold pref".to_string()));
    into.extend(slow.into_iter().map(|j| (j, at)));
    // mov rdi, r12; mov esi, the place; mov edx, eax; mov ecx, si; mov r8d, the issue's
    // offset; mov r9d, the last issue's; mov rax, pref_slow; call rax; cmp eax, 2
    c.set_base::<P>();
    c.st(true, R12, offset_of!(Ctx<P>, pend) as i32, RBP);
    c.b(&[0x4C, 0x89, 0xE7, 0xBE]);
    c.d32(site(i, s, last, false));
    c.b(&[0x89, 0xC2, 0xB9]);
    c.d32(c.2);
    c.b(&[0x41, 0xB8]);
    c.d32(s.off[i]);
    c.b(&[0x41, 0xB9]);
    c.d32(s.last);
    c.b(&[0x48, 0xB8]);
    c.b(&(pref_slow::<P> as *const () as u64).to_le_bytes());
    c.b(&[0xFF, 0xD0, 0x83, 0xF8, 0x02]);
    let declined = c.jcc(CC_E);
    count(c, s.off[i]);
    c.flush_hist();
    c.ld(true, R14, R12, run_off::<P>(offset_of!(Run, base)));
    c.ins(true, &[0x03], R14, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
    if !last {
        c.alu_m(true, 7, R12, offset_of!(Ctx<P>, bail) as i32, 0);
        let on = c.jcc(CC_E);
        c.st(true, R12, offset_of!(Ctx<P>, ring) as i32, R13);
        c.mov_imm(EAX, INTERPRET);
        cexits.push(c.jmp());
        c.patch(on);
    }
    back.push((c.jmp(), cont));
    c.patch(declined);
    c.call_helper::<P>(i, helper, cexits);
    back.push((c.jmp(), cont));
    let _ = exits;
}

/// The FPU's arithmetic with a fast path ([`Cpu::fast_fpu`], which declines having
/// changed nothing): called straight from generated code, the helper only if it declines.
fn fpu_direct_op(op: Op) -> bool {
    matches!(
        op,
        Op::Fpu { op: FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt | FOp::Fmac | FOp::FcmpEq | FOp::FcmpGt | FOp::Fipr | FOp::Ftrv | FOp::Float | FOp::Ftrc | FOp::Fsca, .. }
    )
}

/// [`Cpu::ftrv_usual`] and [`Cpu::fipr_usual`]: whether they did the operation.
extern "C" fn ftrv_direct(cpu: *mut Cpu, n: u32, _: u32) -> u32 {
    // SAFETY: as `fpu_direct`.
    unsafe { &mut *cpu }.ftrv_usual(n as u8) as u32
}

extern "C" fn fipr_direct(cpu: *mut Cpu, n: u32, m: u32) -> u32 {
    // SAFETY: as `fpu_direct`.
    unsafe { &mut *cpu }.fipr_usual(n as u8, m as u8) as u32
}

/// [`Cpu::fast_fpu`] for the instruction `w`: whether it did the operation.
extern "C" fn fpu_direct(cpu: *mut Cpu, w: u32) -> u32 {
    // SAFETY: generated code passes the `Cpu` it runs on, which nothing else touches then.
    let cpu = unsafe { &mut *cpu };
    match decode_cached(w as u16) {
        Op::Fpu { op, n, m } => cpu.fast_fpu(op, n, m) as u32,
        _ => 0,
    }
}

/// The usual single-precision cases of FMUL, FDIV, FADD, FSUB, FMAC, FCMP/EQ, FCMP/GT and FLOAT, as
/// [`Cpu::fast_fpu`] does them (no exception enabled, rounding to nearest, operands and
/// result normal; a compare's may be zero too): the result, T, and FPSCR's cause and flag
/// (inexact alone can be raised). Jumps in `slow` leave with nothing changed. False, with
/// nothing emitted, for what it does not do.
fn fpu_fast(a: &mut Asm, fop: FOp, n: u8, m: u8, mode: u32, slow: &mut Vec<usize>) -> bool {
    // (A block's mode has its rounding mode and exception enables: [`super::KEY`].)
    if mode & (fpscr::PR | fpscr::RM | fpscr::ENABLES) != 0 || !matches!(fop, FOp::Fmul | FOp::Fdiv | FOp::Fadd | FOp::Fsub | FOp::Fmac | FOp::FcmpEq | FOp::FcmpGt | FOp::Float) {
        return false;
    }
    // FMAC is one fused multiply-add: with the host's, where it has one.
    if fop == FOp::Fmac && !std::arch::is_x86_feature_detected!("fma") {
        return false;
    }
    let fpscr_at = offset_of!(Cpu, fpscr) as u32;
    // Register `r`'s single normal: (bits << 1) - 0x01000000 below 0xFE000000 (a zero
    // gives 0xFF000000, which `zero` lets through).
    let plain = |a: &mut Asm, r: u8, zero: bool, slow: &mut Vec<usize>| {
        a.b(&[0x8D, 0x34, r << 3 | r, 0x81, 0xEE]); // lea esi, [r + r]; sub esi, imm
        a.d32(0x0100_0000);
        a.b(&[0x81, 0xFE]); // cmp esi, imm
        a.d32(0xFE00_0000);
        if zero {
            let ok = a.jcc(CC_B);
            a.b(&[0x81, 0xFE]);
            a.d32(0xFF00_0000);
            slow.push(a.jcc(CC_NE));
            a.patch(ok);
        } else {
            slow.push(a.jcc(CC_AE));
        }
    };
    // FPSCR's cause = edx (inexact or nothing), its flag set with it.
    let status = |a: &mut Asm| {
        a.b(&[0x69, 0xD2]); // imul edx, edx, 1 << 12 | 1 << 2
        a.d32(1 << 12 | 1 << 2);
        a.load(EAX, fpscr_at as usize);
        a.alu_r(false, 4, EAX, !(0x3F << 12));
        a.rr(0x09, EAX, EDX);
        a.store(fpscr_at as usize, EAX);
    };
    match fop {
        FOp::Fmul | FOp::Fdiv | FOp::Fadd | FOp::Fsub => {
            a.load(EAX, fpr(mode, n));
            a.load(ECX, fpr(mode, m));
            plain(a, EAX, false, slow);
            plain(a, ECX, false, slow);
            if fop == FOp::Fsub {
                a.b(&[0x81, 0xF1, 0, 0, 0, 0x80]); // xor ecx, 0x80000000: a - b = a + -b
            }
            // xmm0 = a, xmm1 = b; xmm2, xmm3 the same as doubles.
            a.b(&[0x66, 0x0F, 0x6E, 0xC0, 0x66, 0x0F, 0x6E, 0xC9, 0xF3, 0x0F, 0x5A, 0xD0, 0xF3, 0x0F, 0x5A, 0xD9]);
            // xmm0 = the result, its bits in edx: normal, or the slow path's.
            let arith = match fop {
                FOp::Fmul => 0x59,
                FOp::Fdiv => 0x5E,
                _ => 0x58,
            };
            a.b(&[0xF3, 0x0F, arith, 0xC1, 0x66, 0x0F, 0x7E, 0xC2]);
            plain(a, EDX, false, slow);
            if fop == FOp::Fdiv {
                // The largest single is `host_arith`'s to decline: lea esi, [rdx + rdx];
                // cmp esi, 0xFEFFFFFE.
                a.b(&[0x8D, 0x34, 0x12, 0x81, 0xFE]);
                a.d32(0xFEFF_FFFE);
                slow.push(a.jcc(CC_E));
            }
            a.b(&[0xF3, 0x0F, 0x5A, 0xC8]); // cvtss2sd xmm1, xmm0: the result as a double
            if fop == FOp::Fmul {
                // Inexact: the product, exact in a double, is not the result.
                a.b(&[0xF2, 0x0F, 0x59, 0xD3, 0x66, 0x0F, 0x2E, 0xD1]); // mulsd xmm2, xmm3; ucomisd xmm2, xmm1
            } else if fop == FOp::Fdiv {
                // Inexact: the quotient times the divisor, exact in a double, is not the
                // dividend (the host's divide raises its inexact flag for the same).
                a.b(&[0xF2, 0x0F, 0x59, 0xCB, 0x66, 0x0F, 0x2E, 0xCA]); // mulsd xmm1, xmm3; ucomisd xmm1, xmm2
            } else {
                // Inexact, as `inexact`: s = a + b; bb = s - a; e = (a - (s - bb)) + (b - bb);
                // (s - r) + e != 0.
                a.b(&[0x0F, 0x28, 0xE2, 0xF2, 0x0F, 0x58, 0xE3]); // movaps xmm4, xmm2; addsd xmm4, xmm3
                a.b(&[0x0F, 0x28, 0xEC, 0xF2, 0x0F, 0x5C, 0xEA]); // movaps xmm5, xmm4; subsd xmm5, xmm2
                a.b(&[0x0F, 0x28, 0xF4, 0xF2, 0x0F, 0x5C, 0xF5]); // movaps xmm6, xmm4; subsd xmm6, xmm5
                a.b(&[0xF2, 0x0F, 0x5C, 0xD6]); // subsd xmm2, xmm6
                a.b(&[0xF2, 0x0F, 0x5C, 0xDD]); // subsd xmm3, xmm5
                a.b(&[0xF2, 0x0F, 0x58, 0xD3]); // addsd xmm2, xmm3
                a.b(&[0xF2, 0x0F, 0x5C, 0xE1]); // subsd xmm4, xmm1
                a.b(&[0xF2, 0x0F, 0x58, 0xE2]); // addsd xmm4, xmm2
                a.b(&[0x66, 0x0F, 0x57, 0xED, 0x66, 0x0F, 0x2E, 0xE5]); // xorpd xmm5, xmm5; ucomisd xmm4, xmm5
            }
            a.store(fpr(mode, n), EDX);
            a.setcc_edx(CC_NE);
            status(a);
        }
        FOp::Fmac => {
            // FR0 * FRm + FRn, fused; all three normal, and the result.
            a.load(EAX, fpr(mode, 0));
            a.load(ECX, fpr(mode, m));
            a.load(EDX, fpr(mode, n));
            plain(a, EAX, false, slow);
            plain(a, ECX, false, slow);
            plain(a, EDX, false, slow);
            // movd xmm1, eax; movd xmm2, ecx; movd xmm0, edx
            a.b(&[0x66, 0x0F, 0x6E, 0xC8, 0x66, 0x0F, 0x6E, 0xD1, 0x66, 0x0F, 0x6E, 0xC2]);
            // xmm3 = the product, exact in a double; xmm4 = the addend as one
            a.b(&[0xF3, 0x0F, 0x5A, 0xD9, 0xF3, 0x0F, 0x5A, 0xE2, 0xF2, 0x0F, 0x59, 0xDC, 0xF3, 0x0F, 0x5A, 0xE0]);
            // vfmadd231ss xmm0, xmm1, xmm2; movd edx, xmm0
            a.b(&[0xC4, 0xE2, 0x71, 0xB9, 0xC2, 0x66, 0x0F, 0x7E, 0xC2]);
            plain(a, EDX, false, slow);
            a.b(&[0xF3, 0x0F, 0x5A, 0xC8]); // cvtss2sd xmm1, xmm0: the result as a double
            // Inexact, as `soft_fpu`: s = p + c; bb = s - p; e = (p - (s - bb)) + (c - bb);
            // (s - r) + e != 0.
            a.b(&[0x0F, 0x28, 0xEB, 0xF2, 0x0F, 0x58, 0xEC]); // movaps xmm5, xmm3; addsd xmm5, xmm4
            a.b(&[0x0F, 0x28, 0xF5, 0xF2, 0x0F, 0x5C, 0xF3]); // movaps xmm6, xmm5; subsd xmm6, xmm3
            a.b(&[0x0F, 0x28, 0xFD, 0xF2, 0x0F, 0x5C, 0xFE]); // movaps xmm7, xmm5; subsd xmm7, xmm6
            a.b(&[0xF2, 0x0F, 0x5C, 0xDF]); // subsd xmm3, xmm7
            a.b(&[0xF2, 0x0F, 0x5C, 0xE6]); // subsd xmm4, xmm6
            a.b(&[0xF2, 0x0F, 0x58, 0xDC]); // addsd xmm3, xmm4
            a.b(&[0xF2, 0x0F, 0x5C, 0xE9]); // subsd xmm5, xmm1
            a.b(&[0xF2, 0x0F, 0x58, 0xEB]); // addsd xmm5, xmm3
            a.b(&[0x66, 0x0F, 0x57, 0xF6, 0x66, 0x0F, 0x2E, 0xEE]); // xorpd xmm6, xmm6; ucomisd xmm5, xmm6
            a.store(fpr(mode, n), EDX);
            a.setcc_edx(CC_NE);
            status(a);
        }
        FOp::FcmpEq | FOp::FcmpGt => {
            a.load(EAX, fpr(mode, n));
            a.load(ECX, fpr(mode, m));
            plain(a, EAX, true, slow);
            plain(a, ECX, true, slow);
            // movd xmm0, eax; movd xmm1, ecx; ucomiss xmm0, xmm1
            a.b(&[0x66, 0x0F, 0x6E, 0xC0, 0x66, 0x0F, 0x6E, 0xC9, 0x0F, 0x2E, 0xC1]);
            a.setcc_edx(if fop == FOp::FcmpEq { CC_E } else { CC_A });
            set_t(a);
            a.alu_m(false, 4, RBX, fpscr_at as i32, !(0x3F << 12));
        }
        _ => {
            // FLOAT: FPUL as a single; inexact when the single is not the integer.
            a.load(EAX, offset_of!(Cpu, fpul));
            // pxor xmm0, xmm0; pxor xmm1, xmm1; cvtsi2ss xmm0, eax; cvtsi2sd xmm1, eax
            a.b(&[0x66, 0x0F, 0xEF, 0xC0, 0x66, 0x0F, 0xEF, 0xC9, 0xF3, 0x0F, 0x2A, 0xC0, 0xF2, 0x0F, 0x2A, 0xC8]);
            // cvtss2sd xmm2, xmm0; movd edx, xmm0; ucomisd xmm2, xmm1
            a.b(&[0xF3, 0x0F, 0x5A, 0xD0, 0x66, 0x0F, 0x7E, 0xC2, 0x66, 0x0F, 0x2E, 0xD1]);
            a.store(fpr(mode, n), EDX);
            a.setcc_edx(CC_NE);
            status(a);
        }
    }
    true
}

/// An FPU instruction [`Cpu::fast_fpu`] takes: inline where [`fpu_fast`] does it, else by
/// a call to it, and the helper's if that declines.
fn fpu_op<P: PhysMem>(a: &mut Asm, cold: &mut Cold, w: u16, mode: u32, i: usize, s: &Sched, helper: usize, exits: &mut Vec<usize>) {
    a.flush_hist();
    let mut slow = Vec::new();
    // With an inline path, the call behind it is out of the way ([`Cold`]); without, the
    // call is the instruction.
    // FTRV and FIPR in the usual case are a call of their own ([`Cpu::ftrv_usual`]).
    let dot = match decode_cached(w) {
        Op::Fpu { op: FOp::Ftrv, n, .. } if mode & fpscr::PR == 0 => Some((ftrv_direct as *const () as usize, n, 0)),
        Op::Fpu { op: FOp::Fipr, n, m } if mode & fpscr::PR == 0 => Some((fipr_direct as *const () as usize, n, m)),
        _ => None,
    };
    let split = match dot {
        Some((f, n, m)) => {
            // mov rdi, rbx; mov esi, n; mov edx, m; mov rax, f; call rax; test eax, eax; jz slow
            a.b(&[0x48, 0x89, 0xDF, 0xBE]);
            a.d32(n as u32);
            a.b(&[0xBA]);
            a.d32(m as u32);
            a.b(&[0x48, 0xB8]);
            a.b(&(f as u64).to_le_bytes());
            a.b(&[0xFF, 0xD0, 0x85, 0xC0]);
            slow.push(a.jcc(CC_E));
            true
        }
        None => matches!(decode_cached(w), Op::Fpu { op, n, m } if fpu_fast(a, op, n, m, mode, &mut slow)),
    };
    let call = |a: &mut Asm, exits: &mut Vec<usize>| {
        // mov rdi, rbx; mov esi, w; mov rax, fpu_direct; call rax; test eax, eax; jz slow
        a.b(&[0x48, 0x89, 0xDF, 0xBE]);
        a.d32(w as u32);
        a.b(&[0x48, 0xB8]);
        a.b(&(fpu_direct as *const () as usize as u64).to_le_bytes());
        a.b(&[0xFF, 0xD0, 0x85, 0xC0]);
        let slow = a.jcc(CC_E);
        count(a, s.off[i]);
        a.flush_hist();
        let done = a.jmp();
        a.patch(slow);
        a.call_helper::<P>(i, helper, exits);
        done
    };
    if split {
        count(a, s.off[i]);
        a.flush_hist();
        let cont = a.here();
        let Cold { a: c, into, back, exits: cexits, marks, .. } = cold;
        let at = c.0.len();
        marks.push((at, "cold fpu".to_string()));
        into.extend(slow.into_iter().map(|j| (j, at)));
        let done = call(c, cexits);
        back.push((done, cont));
        back.push((c.jmp(), cont));
    } else {
        let done = call(a, exits);
        a.patch(done);
    }
}

/// Where a way out goes next: a constant PC, or the target the branch saved (`Run::target`).
#[derive(Clone, Copy)]
enum Next {
    At(u32),
    Target,
}

/// The way out after a block's last instruction (the last of a block that falls through,
/// or a taken branch's delay slot): where it goes and what it counts ([`exit`]), and
/// whether the run is marked as in a taken branch's slot meanwhile ([`slot`]). A memory
/// access there that has waited (its miss or a fill in flight, by `hit_wait`, which
/// tells the bus the time of its issue) leaves by a copy of it beside the path, which
/// does not say that the bus is still to be told (the clock by then has the wait in it,
/// and the issue's time cannot be had from it).
struct Tail<'a> {
    w: &'a Way,
    next: Next,
    fetch: bool,
    k: u32,
    steps: u32,
    taken: bool,
}

/// A way out of the block: the state the schedule leaves and the counts, written into the
/// machine as the block interpreter's `finish` writes them, then the status returned.
/// `last` is the offset of the last instruction the way ran, if it ran inline (else the
/// helper that ran it has set the bus's last issue already).
/// A way out in a function being generated, to be made a [`LinkSite`]: offsets of its
/// jump and its inline-cache slots in the function.
struct LocalLink {
    /// In the part beside the path ([`Cold`]), where the offsets then are.
    cold: bool,
    jmp: usize,
    /// The displacement of the `lea r11` that names the way's stub for a chain whose checks
    /// fail.
    fail: usize,
    cyc: u64,
    carry: u32,
    last: Option<u32>,
    pc: Option<u32>,
    slots: Option<usize>,
}

/// `k` is the instructions the way ran (each a fetch) and `steps` the steps they were.
#[allow(clippy::too_many_arguments)]
/// The pipeline's state after a way out of `cyc` cycles leaving state `carry`, written to
/// the core from the run (whose base is still the block's): where generated code is left
/// by that way, its link not made or its chain's checks failed.
/// What a way out adds to ebp: its instructions, the fetch it makes beyond theirs (of the
/// slot a BT/S or BF/S not taken looks at, or the instruction a BT or BF skips) and its
/// steps, in ten bits each (one 32-bit immediate). They are counted out
/// ([`Asm::flush_hits`]) at every call into Rust that settles and whenever the fetch
/// history is full, so within its [`super::HIST`] records, one an instruction.
fn way_counts(k: u32, fetch: bool, steps: u32) -> u32 {
    const { assert!(super::HIST <= 1 << COUNT_BITS) };
    debug_assert!(k < 1 << COUNT_BITS && steps < 1 << COUNT_BITS);
    k | (fetch as u32) << COUNT_BITS | steps << (2 * COUNT_BITS)
}

/// The width of each count in ebp ([`way_counts`]).
const COUNT_BITS: u32 = 10;

/// The instructions and the steps in counts not yet counted out ([`way_counts`]; as
/// [`Ctx::pend`] has them).
fn pending(counts: u64) -> (u64, u64) {
    let mask = (1 << COUNT_BITS) - 1;
    (counts & mask, counts >> (2 * COUNT_BITS) & mask)
}

/// Out of a chain by a way's stub, one piece for all of them ([`Code::leaves`]; each stub
/// with this in it was 166 bytes that ran once per way out to Rust): the link in eax,
/// the state the way leaves in ecx, its cycles in edx (r14 has them already), its last
/// issue's offset in edi (all ones: none, the bus has been told), and for a way to a
/// known place that in esi (the piece starts there; for the run's target, at the offset
/// given back). The pipeline's state after the way and its last issue for the bus's
/// time are written here: a chain that goes on has them in the run. Also given back:
/// where the jump to the way out of generated code is.
fn leave<P: PhysMem>(a: &mut Asm) -> (usize, usize) {
    let f = |x: usize| x as i32;
    // Where the way goes.
    a.st(false, RBX, f(offset_of!(Cpu, pc)), RSI);
    a.b(&[0xEB, 0]);
    let known = a.0.len();
    let target = a.here();
    a.ld(false, RSI, R12, run_off::<P>(offset_of!(Run, target)));
    a.st(false, RBX, f(offset_of!(Cpu, pc)), RSI);
    a.0[known - 1] = (a.0.len() - known) as u8;
    a.4 = NO_T;
    a.st(false, R12, offset_of!(Ctx<P>, link) as i32, RAX);
    // The clock back at this block's base: sub r14, rdx. And the fetch history's place.
    a.b(&[0x49, 0x29, 0xD6]);
    a.st(true, R12, offset_of!(Ctx<P>, ring) as i32, R13);
    // The CPU's count of instructions: the run's (as the block began, at the last count:
    // [`Asm::flush_hits`]) and the ways' since, this one's among them: mov eax, ebp; and
    // eax, 0x3FF.
    a.b(&[0x89, 0xE8, 0x25, 0xFF, 0x03, 0, 0]);
    a.ins(true, &[0x03], RAX, Rm::M(R12, run_off::<P>(offset_of!(Run, insns0))), &[]);
    a.st(true, RBX, f(offset_of!(Cpu, insns)), RAX);
    // The way's last issue, for the bus's time: test edi, edi; js over; lea rax, [r14 + rdi]
    a.b(&[0x85, 0xFF, 0x78, 0]);
    let none = a.0.len();
    a.b(&[0x49, 0x8D, 0x04, 0x3E]);
    a.st(true, R12, run_off::<P>(offset_of!(Run, last_now)), RAX);
    a.mov_mi8(R12, run_off::<P>(offset_of!(Run, last_set)), 0);
    a.0[none - 1] = (a.0.len() - none) as u8;
    a.4 = NO_T;
    // The run's base (the clock less the holds), and the core's clock after the way.
    a.b(&[0x4C, 0x89, 0xF0]); // mov rax, r14
    a.ins(true, &[0x2B], RAX, Rm::M(R12, run_off::<P>(offset_of!(Run, held))), &[]);
    a.st(true, R12, run_off::<P>(offset_of!(Run, base)), RAX);
    a.b(&[0x48, 0x01, 0xD0]); // add rax, rdx
    a.ld(true, RSI, R12, offset_of!(Ctx<P>, core) as i32);
    a.st(true, RSI, f(offset_of!(FastCore, cyc)), RAX);
    a.st(false, RSI, f(offset_of!(FastCore, carry)), RCX);
    a.ld(true, RAX, R12, run_off::<P>(offset_of!(Run, held)));
    a.st(true, RSI, f(offset_of!(FastCore, held)), RAX);
    a.mov_mi8(RSI, f(offset_of!(FastCore, fast_valid)), 1);
    a.mov_mi8(RSI, f(offset_of!(FastCore, pipe_valid)), 0);
    a.mov_imm(EAX, EXIT);
    let out = a.jmp();
    (target, out)
}

fn exit<P: PhysMem>(a: &mut Asm, w: &Way, last: Option<u32>, next: Next, fetch: bool, k: u32, steps: u32, links: &mut Vec<LocalLink>) {
    let pipe = offset_of!(Ctx<P>, pipe) as i32;
    let f = |x: usize| x as i32;
    // The pipeline's state after the way, and its last issue for the bus's time, are
    // written where the chain is left ([`leave`]): a chain that goes on has them in the
    // run. The way's instructions, fetches and steps are counted in rbp
    // ([`way_counts`]).
    a.b(&[0x81, 0xC5]); // add ebp, the counts
    a.d32(way_counts(k, fetch, steps));
    // The schedule's events: several as their set, counted once.
    // Only while a performance counter runs: they are its alone ([`Code::events`]).
    if !a.5 {
    } else if let Some(v) = w.set {
        a.ld(true, RDX, R12, offset_of!(Ctx<P>, evc) as i32);
        a.alu_m(true, 0, RDX, 8 * v as i32, 1);
    } else if !w.events.is_empty() {
        a.ld(true, RDX, R12, pipe);
        for &(m, d) in &w.events {
            a.alu_m(true, 0, RDX, f(offset_of!(Pipeline, events) + 8 * m as usize), d as i32);
        }
    }
    a.flush_hist();
    // The run is the next block's: the clock moves to its base (the holds stay). What else
    // the run says of it (which block and schedule, its clock base, the CPU's count of
    // instructions) is written when Rust is called ([`Asm::settle`], [`Run::is`]). And
    // where the next block's checks go if one fails, in r11: lea r11, [rip + the stub].
    if w.cyc != 0 {
        a.alu_r(true, 0, R14, w.cyc as i32);
    }
    a.b(&[0x4C, 0x8D, 0x1D]);
    let fail = a.0.len();
    a.d32(0);
    // The chain: for a target in a register, the targets linked so far ([`SLOT`]: cmp eax,
    // a target; je its checked entry); then the link (its stub until it is linked). The
    // PC and the history's place are written where the chain is left ([`leave`]).
    let slots = matches!(next, Next::Target).then(|| {
        a.ld(false, RAX, R12, run_off::<P>(offset_of!(Run, target)));
        let at = a.here();
        for _ in 0..IC_SLOTS {
            a.b(&[0x3D]);
            a.d32(1);
            a.jcc(CC_E);
        }
        at
    });
    let pc = match next {
        Next::At(pc) => Some(pc),
        Next::Target => None,
    };
    let jmp = a.jmp();
    links.push(LocalLink { cold: false, jmp, fail, cyc: w.cyc, carry: w.carry, last, pc, slots });
}

/// Instruction `j`, the slot of a taken branch (no step of its own) that goes to
/// `target` (`None`: the one in `Run::target` already). Inline, or with the hit path
/// inline, or by the helper, which runs it as the block interpreter runs a taken branch's
/// slot and leaves by the way out itself.
#[allow(clippy::too_many_arguments)]
fn slot<P: PhysMem>(a: &mut Asm, cold: &mut Cold, b: &Block, s: &Sched, j: usize, target: Option<u32>, helper: usize, exits: &mut Vec<usize>, tail: &Tail, links: &mut Vec<LocalLink>) {
    let (pc, mode) = (b.pc.wrapping_add(2 * j as u32), mode_at(b, j));
    if inline(b.ops[j], pc, mode, None) {
        count(a, s.off[j]);
        inline(b.ops[j], pc, mode, Some(&mut *a));
        return;
    }
    let taken = run_off::<P>(offset_of!(Run, taken));
    a.mov_mi8(R12, taken, 1);
    if let Some(t) = target {
        a.mov_mi(false, R12, run_off::<P>(offset_of!(Run, target)), t as i32);
    }
    match (mem_form(b.ops[j], pc, mode), b.ops[j]) {
        (Some(f), _) => mem_op::<P>(a, cold, &f, j, true, s, helper, exits, Some(tail), links),
        (None, Op::Pref { n }) => pref_op::<P>(a, cold, n, j, true, s, helper, exits),
        (None, op) if fpu_direct_op(op) => fpu_op::<P>(a, cold, b.words[j], mode, j, s, helper, exits),
        (None, op) if pure_op(op) => {
            count(a, s.off[j]);
            pure_call::<P>(a, b.words[j]);
        }
        (None, _) => a.call_helper::<P>(j, helper, exits),
    }
    a.mov_mi8(R12, taken, 0);
}

/// `b`'s branch at `br` (and its slot): the ways out, each with the state the schedule
/// gives it. PR is written for the subroutine calls before the slot, the target saved
/// before it too.
/// The taken branch's part for the line its fetch runs on into (`ahead`: its place in
/// [`Ctx::ident`] and its key): if the line is not in the cache, the fill it starts, as the
/// block interpreter makes it there ([`ahead_direct`]). The branch's history record is
/// written (not yet passed by r13); the scratch registers hold nothing.
fn ahead_check<P: PhysMem>(a: &mut Asm, cold: &mut Cold, ahead: Option<(usize, u32)>, off: u32) {
    let Some((i, key)) = ahead else { return };
    a.ld(true, RDX, R12, offset_of!(Ctx<P>, ident) as i32);
    a.ins(false, &[0x81], 7, Rm::M(RDX, 4 * i as i32), &key.to_le_bytes());
    let miss = a.jcc(CC_NE);
    let cont = a.here();
    let Cold { a: c, into, back, marks, .. } = cold;
    marks.push((c.0.len(), "cold ahead".to_string()));
    into.push((miss, c.0.len()));
    // The history as far as written, the run's clock base; then mov rdi, r12; mov esi, si;
    // mov edx, the branch's issue offset; mov rax, ahead_direct; call rax
    c.lea(RAX, R13, 8 * a.1);
    c.st(true, R12, offset_of!(Ctx<P>, ring) as i32, RAX);
    c.set_base::<P>();
    c.st(true, R12, offset_of!(Ctx<P>, pend) as i32, RBP);
    c.b(&[0x4C, 0x89, 0xE7, 0xBE]);
    c.d32(c.2);
    c.b(&[0xBA]);
    c.d32(off);
    c.b(&[0x48, 0xB8]);
    c.b(&(ahead_direct::<P> as *const () as u64).to_le_bytes());
    c.b(&[0xFF, 0xD0]);
    back.push((c.jmp(), cont));
}

/// [`FastCore::ahead_fill`] for generated code: the branch of schedule `si`'s block, issued
/// `off` cycles after the entry's last issue, is taken and the line its fetch runs on into
/// is not in the cache.
extern "C" fn ahead_direct<P: PhysMem>(ctx: *mut Ctx<P>, si: u32, off: u32) {
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, bus, q) = unsafe { (&mut *c.core, &mut *c.bus, &mut *c.q) };
    core.ring_from(c.ring);
    c.run.is(core, si);
    // The branch made no access: the bus has not been told its issue.
    c.run.last_set = false;
    let now = c.run.base + off as u64 + c.run.held;
    core.ahead_fill(&mut c.run, bus, now);
    if c.deadline != 0 {
        // (Nothing chains on if the fill has numbered the cache's contents anew.)
        c.deadline = if bus.ic_epoch == core.epoch { c.chain_deadline(q, pending(c.pend).1) } else { 0 };
    }
    // SAFETY: the bus's own field.
    c.settle_at = bus.bsc.hit_free_from();
}

#[allow(clippy::too_many_arguments)]
fn branch<P: PhysMem>(a: &mut Asm, cold: &mut Cold, b: &Block, s: &Sched, br: usize, ahead: Option<(usize, u32)>, helper: usize, exits: &mut Vec<usize>, links: &mut Vec<LocalLink>) {
    let at = b.pc.wrapping_add(2 * br as u32);
    let pc4 = at.wrapping_add(4);
    let op = b.ops[br];
    let last = s.off[b.ops.len() - 1];
    let len = b.ops.len() as u32;
    let way = |k: usize| s.ways[k].as_ref().expect("a way out the schedule has");
    let pr = offset_of!(Cpu, pr);
    // (The history record leaves edx and the flags alone.)
    let t_held = a.t_held();
    count(a, s.off[br]);
    match op {
        Op::Bt { disp } | Op::BtS { disp } | Op::Bf { disp } | Op::BfS { disp } => {
            // Taken when T is 1 for BT and BT/S, 0 for BF and BF/S.
            let want = matches!(op, Op::Bt { .. } | Op::BtS { .. });
            // T as the instruction before set it, still in edx (test edx, edx), or from SR.
            if t_held {
                a.rr(0x85, EDX, EDX);
            } else {
                a.load(EAX, sr_off());
                a.alu_r(false, 4, EAX, 1);
            }
            let not = a.jcc(if want { CC_E } else { CC_NE });
            // The records still to place are the same on both paths.
            let pending = a.1;
            ahead_check::<P>(a, cold, ahead, s.off[br]);
            // (The way out after the slot, for a slot that waits: [`Tail`].)
            let tail = Tail { w: way(1), next: Next::At(pc4.wrapping_add(disp as u32)), fetch: b.skip.is_some(), k: len, steps: br as u32 + 1, taken: true };
            if b.delayed {
                slot::<P>(a, cold, b, s, br + 1, Some(pc4.wrapping_add(disp as u32)), helper, exits, &tail, links);
            }
            // A taken BT or BF over one instruction fetches the instruction it skips.
            exit::<P>(a, tail.w, Some(last), tail.next, tail.fetch, tail.k, tail.steps, links);
            a.patch(not);
            a.1 = pending;
            // Not taken: a delayed branch's slot is the next step, and its fetch is made here.
            exit::<P>(a, way(0), Some(s.off[br]), Next::At(at.wrapping_add(2)), b.delayed, br as u32 + 1, br as u32 + 1, links);
        }
        _ => {
            let next = match op {
                Op::Bra { disp } => Next::At(pc4.wrapping_add(disp as u32)),
                Op::Bsr { disp } => {
                    a.mov_imm(EAX, pc4);
                    a.store(pr, EAX);
                    Next::At(pc4.wrapping_add(disp as u32))
                }
                Op::Braf { n } | Op::Bsrf { n } => {
                    if matches!(op, Op::Bsrf { .. }) {
                        a.mov_imm(EAX, pc4);
                        a.store(pr, EAX);
                    }
                    a.load(EAX, reg(n));
                    a.alu_r(false, 0, EAX, pc4 as i32);
                    a.st(false, R12, run_off::<P>(offset_of!(Run, target)), EAX);
                    Next::Target
                }
                Op::Jmp { n } | Op::Jsr { n } => {
                    // The target before PR is written (n is never PR).
                    a.load(EAX, reg(n));
                    a.st(false, R12, run_off::<P>(offset_of!(Run, target)), EAX);
                    if matches!(op, Op::Jsr { .. }) {
                        a.mov_imm(EAX, pc4);
                        a.store(pr, EAX);
                    }
                    Next::Target
                }
                _ => {
                    // RTS
                    a.load(EAX, pr);
                    a.st(false, R12, run_off::<P>(offset_of!(Run, target)), EAX);
                    Next::Target
                }
            };
            ahead_check::<P>(a, cold, ahead, s.off[br]);
            if b.delayed {
                let target = match next {
                    Next::At(t) => Some(t),
                    Next::Target => None,
                };
                let tail = Tail { w: way(1), next, fetch: false, k: len, steps: br as u32 + 1, taken: true };
                slot::<P>(a, cold, b, s, br + 1, target, helper, exits, &tail, links);
            }
            exit::<P>(a, way(1), Some(last), next, false, len, br as u32 + 1, links);
        }
    }
}

/// Whether `b` is worth a function: some instruction runs inline.
pub(super) fn worth(b: &Block) -> bool {
    (0..b.ops.len()).any(|i| runs_inline(b, i))
}

/// Generate `b`'s function for schedule `s`, its helper `helper`; its ways out that can be
/// chained are added to `sites` (their index is the link's id).
/// ACCUCAST_JIT_MAP=FILE: what each piece of generated code is, a line `start end kind` (hex
/// addresses), for attributing a profile's samples inside it.
fn map_out(at: usize, marks: &[(usize, String)], end: usize, bytes: &[u8]) {
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};
    static OUT: OnceLock<Option<Mutex<std::io::BufWriter<std::fs::File>>>> = OnceLock::new();
    let out = OUT.get_or_init(|| std::env::var_os("ACCUCAST_JIT_MAP").and_then(|p| std::fs::File::create(p).ok()).map(|f| Mutex::new(std::io::BufWriter::new(f))));
    let Some(out) = out else { return };
    let mut out = out.lock().unwrap();
    for (k, (o, kind)) in marks.iter().enumerate() {
        let e = marks.get(k + 1).map_or(end, |m| m.0);
        let _ = writeln!(out, "{:x} {:x} {kind}", at + o, at + e);
        // The code itself, for the first few pieces of each kind of this size.
        static SEEN: Mutex<Vec<(String, usize, u32)>> = Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap();
        let n = match seen.iter_mut().find(|x| x.0 == *kind && x.1 == e - o) {
            Some(x) => {
                x.2 += 1;
                x.2
            }
            None => {
                seen.push((kind.clone(), e - o, 1));
                1
            }
        };
        if n <= 2 {
            let hex: String = bytes[*o..e].iter().map(|b| format!("{b:02x}")).collect();
            let _ = writeln!(out, "# {:x} {kind}: {hex}", at + o);
        }
    }
    let _ = out.flush();
}

fn op_name(op: Op) -> String {
    let d = format!("{op:?}");
    d.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_string()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compile<P: PhysMem>(code: &mut Code, b: &Block, s: &Sched, si: usize, lines: &[usize], due: Option<u8>, ahead: Option<(usize, u32)>, helper: usize, sites: &mut Vec<LinkSite>) -> Option<Compiled> {
    if b.br.is_some() && !branch_compiled(b) {
        return None;
    }
    if s.ways.iter().flatten().any(|w| w.events.iter().any(|&(_, d)| d > i32::MAX as u64)) {
        return None;
    }
    let mut a = Asm(Vec::new(), 0, si as u32, (code.waits.0, code.waits.1, code.mem), NO_T, code.events);
    let mut exits = Vec::new();
    let mut links = Vec::new();
    // A check of the way in that fails leaves the chain by the way's own stub, which r11
    // names; which block it led to is said here, just before the way in (a place the
    // host has fetched with it: beside the path this was a line of its own to miss for
    // every chain that failed).
    // A check of a line that fails first asks for the fill ([`Code::fill`]), with the
    // schedule's facts as [`fill_direct`] takes them: mov rsi, si | entry << 32; mov rcx,
    // pc | bi << 32; mov r8, first | last << 32; lea r9, [rip + the body]; jmp the piece.
    let mut marks = vec![(0, "fail".to_string())];
    // (The body's jumps to the shared pieces.)
    let mut to = Vec::new();
    a.b(&[0x48, 0xBE]);
    a.b(&(si as u64 | (s.entry as u64) << 32).to_le_bytes());
    a.b(&[0x48, 0xB9]);
    a.b(&(s.pc as u64 | (s.bi as u64) << 32).to_le_bytes());
    a.b(&[0x49, 0xB8]);
    a.b(&(s.first as u64 | (s.last as u64) << 32).to_le_bytes());
    a.b(&[0x4C, 0x8D, 0x0D]);
    let body_lea = a.0.len();
    a.d32(0);
    to.push((a.jmp(), code.fill));
    let fail = a.here();
    a.ins(false, &[0xC7], 0, Rm::M(R12, offset_of!(Ctx<P>, link_to) as i32), &(s.bi as u32 + 1).to_le_bytes());
    a.b(&[0x41, 0xFF, 0xE3]); // jmp r11
    let checked = a.here();
    marks.push((checked, "checks".to_string()));
    let mut cold = Cold { a: Asm(Vec::new(), 0, si as u32, (code.waits.0, code.waits.1, code.mem), NO_T, code.events), marks: Vec::new(), into: Vec::new(), back: Vec::new(), exits: Vec::new(), to: Vec::new() };
    // The way in from another block's way out (the way has moved the clock to this block's
    // base): the checks a block's entry makes. The block's code still what the cache
    // holds: each of its lines' places holds the number wanted ([`super::Checks`]; the
    // numbers are written when a chain is linked: [`link`]). When all lines change, or
    // their numbers, the chains are undone ([`unlink`]).
    let mut fails = Vec::new();
    a.ld(true, RDX, R12, offset_of!(Ctx<P>, ident) as i32);
    let wants = a.0.len() + 6;
    for &i in lines {
        // cmp dword [rdx + 4 i], the number; jne
        a.b(&[0x81, 0xBA]);
        a.d32(4 * i as u32);
        a.d32(0);
        let j = a.jcc(CC_NE);
        a.0[j..j + 4].copy_from_slice(&(-(j as i32 + 4)).to_le_bytes());
    }
    debug_assert_eq!(a.0.len() + 6, wants + CHECK * lines.len());
    // Its last issue before the deadline.
    a.lea(RAX, R14, s.last as i32);
    a.ins(true, &[0x3B], RAX, Rm::M(R12, offset_of!(Ctx<P>, deadline) as i32), &[]);
    fails.push(a.jcc(CC_AE));
    // (Its steps are within the quiet run's: the deadline is none that the steps left
    // might not reach, [`chain_deadline`].)
    let mut waiting = None;
    if let Some(d) = due {
        // A target due while a fill is going in waits for it: by the chain for that wait
        // if there is one (`link_wait`), else the interpreter's. Else the fetch starts
        // afresh there.
        a.lea(RAX, R14, d as i32);
        a.ld(true, RCX, R12, offset_of!(Ctx<P>, core) as i32);
        a.ld(true, RDX, RCX, offset_of!(FastCore, ifill_end) as i32);
        a.alu_r(true, 0, RDX, 3);
        a.rr64(0x39, RAX, RDX);
        waiting = Some(a.jcc(CC_B));
        a.alu_r(true, 5, RAX, 1);
        a.st(true, RCX, (offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 0)) as i32, RAX);
        a.mov_mi(false, RCX, (offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 1)) as i32, (b.pc & !3) as i32);
    }
    // Room in the fetch history for its records: else the last eight go back to its start
    // (out of the way, below).
    a.ins(true, &[0x3B], R13, Rm::M(R12, offset_of!(Ctx<P>, hist_limit) as i32), &[]);
    let full = a.jcc(CC_AE);
    let body = a.here();
    a.patch(body_lea);
    for j in fails {
        a.0[j..j + 4].copy_from_slice(&(fail as i32 - (j as i32 + 4)).to_le_bytes());
    }
    let mut waits;
    {
        waits = usize::MAX;
        // What runs less: a target that waits, and the fetch history's last eight records
        // moved back to its start (where the counts in registers are counted out too:
        // that bounds them).
        let c = &mut cold.a;
        cold.marks.push((c.0.len(), "cold checks".to_string()));
        if let Some(j) = waiting {
            // The target is due before the fill is over (rdx: three cycles after its
            // end): after the wait it is due the cycle after that, so many cycles from
            // the clock: lea rax, [rdx + 1]; sub rax, r14. Each wait met has its own state
            // for the block to be entered in, and so its own code: the slots.
            cold.into.push((j, c.0.len()));
            c.b(&[0x48, 0x8D, 0x42, 0x01, 0x4C, 0x29, 0xF0]);
            waits = c.0.len();
            // (A slot not in use, and none for the wait: as a check that failed.)
            for _ in 0..WAIT_SLOTS {
                c.b(&[0x48, 0x3D]);
                c.d32(u32::MAX);
                cold.back.push((c.jcc(CC_E), fail));
            }
            cold.back.push((c.jmp(), fail));
        }
        cold.into.push((full, c.0.len()));
        c.flush_hits::<P>();
        c.ld(true, RDI, R12, offset_of!(Ctx<P>, hist_base) as i32);
        for k in 0..8 {
            c.ld(true, RAX, R13, 8 * k - 64);
            c.st(true, RDI, 8 * k, RAX);
        }
        c.lea(R13, RDI, 64);
        cold.back.push((c.jmp(), body));
    }
    // The way out of a block that falls through, for its last instruction to have a copy
    // of ([`Tail`]).
    let tail = match (b.br, &s.ways[0]) {
        (None, Some(w)) => {
            let len = b.ops.len() as u32;
            Some(Tail { w, next: Next::At(b.pc.wrapping_add(2 * len)), fetch: false, k: len, steps: len, taken: false })
        }
        _ => None,
    };
    for i in 0..b.ops.len() {
        if b.br == Some(i) {
            marks.push((a.0.len(), format!("branch {}", op_name(b.ops[i]))));
            branch::<P>(&mut a, &mut cold, b, s, i, ahead, helper, &mut exits, &mut links);
            break;
        }
        let (pc, mode) = (b.pc.wrapping_add(2 * i as u32), mode_at(b, i));
        if inline(b.ops[i], pc, mode, None) {
            marks.push((a.0.len(), format!("inline {}", op_name(b.ops[i]))));
            count(&mut a, s.off[i]);
            inline(b.ops[i], pc, mode, Some(&mut a));
        } else if let Some(f) = mem_form(b.ops[i], pc, mode) {
            marks.push((a.0.len(), format!("mem {}{}", if f.store { "store" } else { "load" }, if (s.xmask | s.noacc) >> i & 1 != 0 { " (helper)" } else { "" })));
            let last = b.br.is_none() && i + 1 == b.ops.len();
            mem_op::<P>(&mut a, &mut cold, &f, i, last, s, helper, &mut exits, tail.as_ref().filter(|_| last), &mut links);
        } else if fpu_direct_op(b.ops[i]) {
            marks.push((a.0.len(), "fpu".to_string()));
            fpu_op::<P>(&mut a, &mut cold, b.words[i], mode, i, s, helper, &mut exits);
        } else if let Op::Pref { n } = b.ops[i] {
            marks.push((a.0.len(), "pref".to_string()));
            pref_op::<P>(&mut a, &mut cold, n, i, b.br.is_none() && i + 1 == b.ops.len(), s, helper, &mut exits);
        } else if let Some((kind, n)) = match b.ops[i] {
            Op::Movca { n } => Some((0, n)),
            Op::Ocbi { n } => Some((1, n)),
            Op::Ocbp { n } => Some((2, n)),
            Op::Ocbwb { n } => Some((3, n)),
            _ => None,
        } {
            marks.push((a.0.len(), "cache op".to_string()));
            cacheop_op::<P>(&mut a, &mut cold, kind, n, i, b.br.is_none() && i + 1 == b.ops.len(), s, helper, &mut exits);
        } else if pure_op(b.ops[i]) {
            marks.push((a.0.len(), "pure".to_string()));
            count(&mut a, s.off[i]);
            pure_call::<P>(&mut a, b.words[i]);
        } else {
            marks.push((a.0.len(), format!("helper {}", op_name(b.ops[i]))));
            a.call_helper::<P>(i, helper, &mut exits);
        }
    }
    if b.br.is_none() {
        marks.push((a.0.len(), "way out".to_string()));
        // Falls through: the way the schedule has for it.
        let last = b.ops.len() - 1;
        let w = s.ways[0].as_ref()?;
        let lo = runs_inline(b, last).then(|| s.off[last]);
        let len = b.ops.len() as u32;
        exit::<P>(&mut a, w, lo, Next::At(b.pc.wrapping_add(2 * len)), false, len, len, &mut links);
    }
    // Each way's stub: which link was taken unlinked, and out. After the body for the
    // body's ways (which end it: nothing runs on into them, and a way that leaves the
    // chain has just run the lines before), with the code beside the path for a way that
    // is there.
    let first = sites.len() as u32;
    let mut stubs = Vec::new();
    marks.push((a.0.len(), "stubs".to_string()));
    for (k, l) in links.iter().enumerate() {
        let x = if l.cold {
            cold.marks.push((cold.a.0.len(), "cold stub".to_string()));
            &mut cold.a
        } else {
            &mut a
        };
        let rel = |x: &mut Asm, from: usize, to: usize| x.0[from..from + 4].copy_from_slice(&((to as i64 - (from as i64 + 4)) as i32).to_le_bytes());
        // From the next block's checks, one of which failed: mov eax, the link and that;
        // jmp over the next. From the way itself, not linked: mov eax, the link.
        let failed = x.0.len();
        rel(x, l.fail, failed);
        x.b(&[0xB8]);
        x.d32(first + k as u32 | FAILED);
        x.b(&[0xEB, 0x05]);
        let stub = x.0.len();
        stubs.push(stub);
        x.b(&[0xB8]);
        x.d32(first + k as u32);
        // What the way leaves, for the piece all the stubs go out by ([`leave`]): mov
        // ecx, the state; mov edx, its cycles; mov edi, its last issue (or none); mov
        // esi, where it goes, if that is known.
        debug_assert!(l.cyc < 1 << 31 && l.last.is_none_or(|o| o < 1 << 31));
        x.b(&[0xB9]);
        x.d32(l.carry);
        match l.cyc {
            0 => x.b(&[0x31, 0xD2]),
            c => {
                x.b(&[0xBA]);
                x.d32(c as u32);
            }
        }
        x.b(&[0xBF]);
        x.d32(l.last.unwrap_or(u32::MAX));
        if let Some(pc) = l.pc {
            x.b(&[0xBE]);
            x.d32(pc);
        }
        let out = x.jmp();
        rel(x, l.jmp, stub);
        if let Some(sl) = l.slots {
            for j in 0..IC_SLOTS as usize {
                rel(x, sl + SLOT * j + 7, stub);
            }
        }
        let piece = if l.pc.is_some() { code.leaves.0 } else { code.leaves.1 };
        if l.cold { &mut cold.to } else { &mut to }.push((out, piece));
    }
    // The body, and the rest after it.
    if !code.room(a.0.len(), cold.a.0.len()) {
        return None;
    }
    let (at, far) = (code.next(), code.next_after(a.0.len()));
    let rel = |from: usize, to: usize| (to as i64 - (from as i64 + 4)) as i32;
    for &(from, to) in &cold.into {
        a.0[from..from + 4].copy_from_slice(&rel(at + from, far + to).to_le_bytes());
    }
    for &(from, to) in &cold.back {
        cold.a.0[from..from + 4].copy_from_slice(&rel(far + from, at + to).to_le_bytes());
    }
    for e in exits {
        a.0[e..e + 4].copy_from_slice(&rel(at + e, code.epi).to_le_bytes());
    }
    for &e in &cold.exits {
        cold.a.0[e..e + 4].copy_from_slice(&rel(far + e, code.epi).to_le_bytes());
    }
    for &(e, to) in &cold.to {
        cold.a.0[e..e + 4].copy_from_slice(&rel(far + e, to).to_le_bytes());
    }
    for &(e, to) in &to {
        a.0[e..e + 4].copy_from_slice(&rel(at + e, to).to_le_bytes());
    }
    let put = (code.put(&a.0)?, code.put(&cold.a.0)?);
    debug_assert_eq!(put, (at, far));
    map_out(at, &marks, a.0.len(), &a.0);
    map_out(far, &cold.marks, cold.a.0.len(), &cold.a.0);
    for (l, stub) in links.into_iter().zip(stubs) {
        let base = if l.cold { far } else { at };
        sites.push(LinkSite { cyc: l.cyc, last: l.last, jmp: base + l.jmp, carry: l.carry, slots: l.slots.map(|o| (base + o, 0)), to: Vec::new(), stub: base + stub, home: (base + l.jmp, l.slots.map(|o| base + o)), tramp: None, hashed: false });
    }
    // SAFETY: the way in is of the `BlockFn` type.
    Some(Compiled { entry: unsafe { std::mem::transmute::<usize, BlockFn>(code.enter) }, body: at + body, checked: at + checked, wants: at + wants, checks: lines.len() as u8, fail: at + fail, waits: if waits == usize::MAX { 0 } else { far + waits } })
}

/// A chain from `f`'s checked entry, for a target that is due `later` cycles from the
/// clock once it has waited `wait` cycles for the fill going in, into `to`: the same
/// block's code for the state with the target due then (its last issue `last` cycles
/// from the clock, the block at `pc`). What Rust does on that entry
/// ([`FastCore::target_wait`], `run_block`): the wait counted as the cache's and not the
/// branch's, the fetch afresh from the target; with the checks `to`'s own entry would
/// make that `f`'s has not made (the lines' contents are the same block's). Whether
/// there is such a chain now.
pub(super) fn link_wait<P: PhysMem>(code: &mut Code, f: &Compiled, later: u8, wait: u8, to: &Compiled, last: u32, pc: u32) -> bool {
    if f.waits == 0 {
        return false;
    }
    let mut free = None;
    for k in 0..WAIT_SLOTS {
        let slot = f.waits + WAIT_SLOT * k;
        // SAFETY: the slot's immediate, in `f`'s code.
        match unsafe { ((slot + 2) as *const u32).read_unaligned() } {
            v if v == later as u32 => return true,
            u32::MAX if free.is_none() => free = Some(slot),
            _ => {}
        }
    }
    let Some(slot) = free else { return false };
    let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
    // Its last issue before the deadline, and room in the fetch history (else Rust's).
    a.lea(RAX, R14, last as i32);
    a.ins(true, &[0x3B], RAX, Rm::M(R12, offset_of!(Ctx<P>, deadline) as i32), &[]);
    let late = a.jcc(CC_AE);
    a.ins(true, &[0x3B], R13, Rm::M(R12, offset_of!(Ctx<P>, hist_limit) as i32), &[]);
    let full = a.jcc(CC_AE);
    a.lea(RAX, R14, later as i32 - 1);
    a.ld(true, RCX, R12, offset_of!(Ctx<P>, core) as i32);
    a.st(true, RCX, (offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 0)) as i32, RAX);
    a.mov_mi(false, RCX, (offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 1)) as i32, (pc & !3) as i32);
    a.alu_m(true, 0, RCX, (offset_of!(FastCore, stats) + offset_of!(FastStats, waits)) as i32, 1);
    a.ld(true, RDX, R12, offset_of!(Ctx<P>, pipe) as i32);
    let events = |m: usize| (offset_of!(Pipeline, events) + 8 * m) as i32;
    a.alu_m(true, 0, RDX, events(super::super::timing::mode::HOLD_IC), wait as i32);
    a.alu_m(true, 5, RDX, events(super::super::timing::mode::WAIT_BRANCH), wait as i32);
    let into = a.jmp();
    let Some(at) = code.put(&a.0) else { return false };
    map_out(at, &[(0, "wait chain".to_string())], a.0.len(), &a.0);
    code.patch_rel(at + late, f.fail);
    code.patch_rel(at + full, f.fail);
    code.patch_rel(at + into, to.body);
    code.patch_imm(slot + 2, later as u32);
    code.patch_rel(slot + 8, at);
    true
}

/// Undo `site`'s chains: it leads to its stub again, as when its function was generated.
pub(super) fn unlink(code: &mut Code, site: &mut LinkSite) {
    let (jmp, slots) = site.home;
    code.patch_rel(jmp, site.stub);
    if let Some(first) = slots {
        for j in 0..IC_SLOTS as usize {
            code.patch_imm(first + SLOT * j + 1, 1);
            code.patch_rel(first + SLOT * j + 7, site.stub);
        }
    }
    (site.jmp, site.slots) = (jmp, slots.map(|f| (f, 0)));
    site.to.clear();
    site.hashed = false;
}

/// Link the way out `site` into `t`: it leads to `t`'s checked entry (the checks a block's
/// entry makes: the block's code still what the cache holds, its run before the deadline
/// and within the step budget, its fetch not waiting for a fill; then its body), whose
/// numbers are written as the cache holds them now. With `again`, in place of the chain it
/// has to `t`'s PC (into a block decoded again since). Whether it was linked (an indirect
/// way's slots may all be in use, or the code full).
pub(super) fn link(code: &mut Code, site: &mut LinkSite, t: &Target, again: bool, ind: &mut [Ind]) -> bool {
    // An indirect way's chain goes into the slot it has for the target already, else into
    // its next free one; with its slots all in use, into the table of targets ([`Ind`]),
    // which the way then looks in past its slots.
    let known = site.to.iter().position(|x| x.0 == t.pc);
    if site.slots.is_some() && known.is_none() && again {
        return false;
    }
    // The numbers the target's checks want, as they are now.
    debug_assert_eq!(t.checks.len(), t.code.checks as usize);
    for (k, &(i, want)) in t.checks.iter().enumerate() {
        // SAFETY: the check's displacement, in the target's code.
        debug_assert_eq!(unsafe { ((t.code.wants + CHECK * k - 4) as *const u32).read_unaligned() }, 4 * i as u32);
        code.patch_imm(t.code.wants + CHECK * k, want);
    }
    let thunk = t.code.checked;
    match site.slots {
        None => {
            code.patch_rel(site.jmp, thunk);
            site.to.clear();
            site.to.push((t.pc, t.bi + 1, 0));
        }
        Some((first, used)) => {
            let slot = match known {
                Some(k) => Some(site.to[k].2).filter(|&s| s != usize::MAX),
                None if used < IC_SLOTS => {
                    site.slots = Some((first, used + 1));
                    Some(first + SLOT * used as usize)
                }
                None => None,
            };
            match slot {
                Some(slot) => {
                    code.patch_imm(slot + 1, t.pc);
                    code.patch_rel(slot + 7, thunk);
                }
                None => {
                    // Into the table, the way leading to it past its slots. (A way leaves
                    // in one FPSCR mode, so all its targets have the same key.)
                    let Some(key) = ind_key(site.carry, t.mode) else { return false };
                    if site.tramp.is_none() {
                        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true);
                        a.b(&[0xB9]);
                        a.d32(key);
                        a.b(&[0x48, 0xBE]);
                        a.b(&(site.stub as u64).to_le_bytes());
                        a.b(&[0xE9]);
                        let rel = a.0.len();
                        a.d32(0);
                        let Some(at) = code.put(&a.0) else { return false };
                        map_out(at, &[(0, "ind way".to_string())], a.0.len(), &a.0);
                        code.patch_rel(at + rel, code.ind);
                        site.tramp = Some(at);
                    }
                    if !site.hashed {
                        code.patch_rel(site.jmp, site.tramp.expect("made above"));
                        site.hashed = true;
                    }
                    ind[ind_slot(t.pc, key)] = Ind { pc: t.pc, carry: key, code: thunk };
                }
            }
            let entry = (t.pc, t.bi + 1, slot.unwrap_or(usize::MAX));
            match known {
                Some(k) => site.to[k] = entry,
                None if site.to.len() < TARGETS => site.to.push(entry),
                None => {}
            }
        }
    }
    true
}

