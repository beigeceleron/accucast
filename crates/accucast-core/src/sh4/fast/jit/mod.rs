// The slow paths later stages of the AArch64 backend call (loads, stores, chains).
#![cfg_attr(target_arch = "aarch64", allow(dead_code))]

//! Generated code for blocks: what every host's code generator shares.
//!
//! A block's function is generated once per schedule it runs from ([`super::Sched`]) by
//! the host's backend (`x64`, `a64`). This module is what the backends and the block core
//! have in common: the context generated code runs with ([`Ctx`]), the Rust it calls
//! ([`helper`] and the slow paths of the inline loads, stores and cache instructions), and
//! the numbers both sides agree on (the statuses, the link ids, the counts a way out adds,
//! the table of indirect targets). See the x86-64 backend's notes for how a function runs.

use super::super::cache::{Line, ccr};
use super::*;
use std::ffi::c_void;
use std::mem::offset_of;

#[cfg(target_arch = "x86_64")]
mod x64;
#[cfg(target_arch = "x86_64")]
pub(super) use x64::{Code, Compiled, LinkSite, compile, link, link_wait, unlink, worth};
#[cfg(target_arch = "x86_64")]
use x64::stub_id;

#[cfg(target_arch = "aarch64")]
mod a64;
#[cfg(target_arch = "aarch64")]
pub(super) use a64::{Code, Compiled, LinkSite, compile, link, link_wait, unlink, worth};
#[cfg(target_arch = "aarch64")]
use a64::stub_id;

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
    /// Where a load's inline hit path looks for its line (a store's: `oc_store`): the operand
    /// cache's lines in the modes it handles ([`load_mode`]), else lines that nothing hits
    /// ([`NO_LINES`]). And the cycle from which a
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
    /// `oc_hit` for a store ([`hit_mode`]).
    pub oc_store: *const Line,
    /// The fetch history's next slot.
    pub ring: *mut u64,
    /// For the inline hit path: the operand cache's lines, the bus's settle cycle, whether
    /// the cache is in a mode the hit path handles for loads (1) or not (0).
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
    /// The operand cache's mode the code is for, which is the bus's while it runs
    /// ([`super::Hits`]): for what Rust takes over from its hit path.
    pub hits: super::Hits,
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


/// A function generated code calls (or that calls it): on x86-64 by the System V
/// convention whatever the host, as the code generator writes calls (on Windows too);
/// elsewhere the platform's C convention.
macro_rules! host_fn {
    ($(#[$m:meta])* $v:vis fn $name:ident $($rest:tt)*) => {
        #[cfg(target_arch = "x86_64")]
        $(#[$m])* $v extern "sysv64" fn $name $($rest)*
        #[cfg(not(target_arch = "x86_64"))]
        $(#[$m])* $v extern "C" fn $name $($rest)*
    };
}

host_fn! {
/// Instruction `i` of the block, run as the block interpreter runs it.
pub(super) fn helper<P: PhysMem>(ctx: *mut Ctx<P>, i: u32, si: u32) -> u32 {
    let r = helper_step::<P>(ctx, i, si);
    // SAFETY: as in `helper_step`; the pointer is to the bus's own field.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}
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
    // (The operand cache's mode, which the code's hit path is made for, changes only with
    // a change to all the instruction cache's lines: looked for below.)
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

host_fn! {
/// A load or store by instruction `i` at `a` that hits the operand cache while a fill has
/// not settled, where [`Bsc::hit`](super::super::bsc::Bsc::hit) may make it wait: the bus's
/// part of the instruction and the run's account of it, as [`FastCore::one`] makes them
/// through [`FastTimer::access`] and the cache's slow path. The data's move, the hit's
/// count and the history record stay with the generated code (the record at the issue
/// cycle, the clock with the wait after it). Null, with the bus as it was but for its
/// time, when the block's last instruction (`last`) would have to wait: the way out takes
/// the bus's time from the clock, which the wait would move past the issue, so that is the
/// helper's.
pub(super) fn hit_wait<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> *mut Line {
    let r = hit_wait_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}
}

#[inline(always)]
fn hit_wait_step<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> *mut Line {
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, q, n) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.q, &mut *c.n) };
    let (i, len, last, store) = site_of(what);
    let line = c.hits.line(a);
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
        bus.bsc.hit(a & 0x1FFF_FFE0, (a >> 2) & 7, store != 0);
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

host_fn! {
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
pub(super) fn fill_direct<P: PhysMem>(ctx: *mut Ctx<P>, si_entry: u64, stub: usize, pc_bi: u64, first_last: u64, body: usize) -> usize {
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
    let id = stub_id(stub) & !FAILED;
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
    // (The block's first line is not in the cache: a target that misses.)
    if let Some(d) = due
        && super::super::timing::target_due(now + d as u64, core.ifill_end, false) > now + d as u64
    {
        let wait = super::super::timing::target_due(now + d as u64, core.ifill_end, false) - (now + d as u64);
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
    let data_late = if due.is_some() { core.target_late(entry) } else { 0 };
    let late = (data + data_late + 1).saturating_sub(now + first as u64);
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
    core.fetch_from = (data + data_late, pc & !3);
    core.stats.fills += 1;
    core.stats.chain_fills += 1;
    // (The block's fetches are counted as hits, its first among them: that one was the
    // miss.)
    bus.stats.ic_hits = bus.stats.ic_hits.wrapping_sub(1);
    bus.bsc.fetched = None;
    bus.bsc.fetch_cached();
    body
}
}

host_fn! {
/// A load or store at `a` that the path in generated code is not for, or cannot take as
/// things are, and that [`Code::mem`] has not taken itself (the cache's RAM mode's usual
/// cases: see there): `what` is [`site`]'s word with the access's size from bit 18 (and
/// [`TAIL`]), `offs` its issue's offset in the schedule and from bit 16 the last
/// issue's, `desc` where in the CPU the data is, from bit 14 where the base register is,
/// and in bits 28 and 29 whether that is incremented after or decremented before. A line
/// where the hit path looks ([`super::Hits::area`]) that waits or misses ([`hit_wait`]); whatever that leaves, and any other
/// address, through the bus ([`mem_slow`]). Then the data's move, the hit's count, the
/// base register and the history's record at the issue cycle. 0 when done, 1 when done
/// and the block is the block interpreter's from here, 2 when nothing is done and the
/// access is the helper's (an address not aligned among them).
pub(super) fn mem_other<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, offs: u32, desc: u32) -> u32 {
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
    let line = if c.hits.area(a) && c.hit_ok != 0 && (store == 0 || hit_mode(bus.ccr())) { hit_wait::<P>(ctx, what, a, si, off, end) } else { std::ptr::null_mut::<Line>() };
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
}

host_fn! {
/// A load or store by instruction `i` at `a` that the inline paths and [`hit_wait`] leave
/// (a line or a victim outside system RAM, P0, P2 and P3, a store written through, a
/// store queue that must wait): the access through the bus, as the instruction makes it
/// under [`FastCore::one`] (`Timed` over [`FastTimer::access`]), and the run's account of
/// it as there. A store's data is in `Ctx::val`, where a load's is left. 0 when done, 2
/// when it is the helper's: the block's last instruction (the way out takes the bus's
/// time from the clock, which a wait would move), or an address among the CPU's own
/// registers and cache arrays (whose accesses the timer answers or stops at).
pub(super) fn mem_slow<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    let r = mem_slow_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}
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

host_fn! {
/// OCBI, OCBP, OCBWB and MOVCA.L (`what`'s bits 18 and 19: 1, 2, 3 and 0) by instruction
/// `i` at `a`: the cache's part of the instruction and the run's account of it, as
/// [`pref_slow`] makes them for PREF (MOVCA's store after its allocation too). 0 when done,
/// 2 when it is the helper's: the block's last instruction, an address among the CPU's own
/// registers and cache arrays, a MOVCA that would fault.
pub(super) fn cache_slow<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    let r = cache_slow_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}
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
#[cfg(target_arch = "x86_64")]
pub(super) type BlockFn = unsafe extern "sysv64" fn(*mut Cpu, *mut c_void, usize) -> u32;
#[cfg(not(target_arch = "x86_64"))]
pub(super) type BlockFn = unsafe extern "C" fn(*mut Cpu, *mut c_void, usize) -> u32;

fn reg(n: u8) -> usize {
    std::mem::offset_of!(Cpu, r) + 4 * (n as usize & 15)
}

fn sr_off() -> usize {
    std::mem::offset_of!(Cpu, sr)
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

/// The cache mode the inline hit path handles for stores: on, copy-back in P1, no RAM mode
/// (with either way of numbering lines, `CCR.OIX`, and P0 by `CCR.WT`: [`super::Hits`]).
pub(super) fn hit_mode(ccr: u32) -> bool {
    load_mode(ccr) && ccr & ccr::CB != 0
}

/// The same for loads (and PREF): written through or copied back, a line that is there is
/// read, and one that is not is filled, the same way (dcload keeps P1 written through).
pub(super) fn load_mode(ccr: u32) -> bool {
    ccr & (ccr::OCE | ccr::ORA) == ccr::OCE
}

/// The cache in RAM mode (`CCR.ORA`), as the inline paths for it take it: on, half of it RAM
/// at 0x7C000000-0x7FFFFFFF and the other half a cache of 256 lines.
pub(super) fn ora_mode(ccr: u32) -> bool {
    ccr & (ccr::OCE | ccr::ORA | ccr::OIX) == ccr::OCE | ccr::ORA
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

host_fn! {
/// The instruction `w`, one [`pure_op`] says works on the registers alone.
fn pure_direct<P: PhysMem>(ctx: *mut Ctx<P>, w: u32) {
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (cpu, bus) = unsafe { (&mut *c.cpu, &mut *c.bus) };
    // (No bus access is made, and its PC is not looked at.)
    let _ = cpu.exec(bus, decode_cached(w as u16), 0);
}
}

/// Offsets into the context, the run and the rest of the machine.
fn run_off<P: PhysMem>(f: usize) -> i32 {
    (offset_of!(Ctx<P>, run) + f) as i32
}

host_fn! {
/// A PREF by instruction `i` of `a` that is not a hit to pass over: one that flushes a store
/// queue, or misses a line of system RAM (the cache in the mode [`load_mode`]). What
/// [`FastCore::one`] and the helper after it do for the instruction. 0: done, generated
/// code goes on (its record at the issue cycle, the clock with any wait after it, and out
/// if `bail` is set); 2: nothing done, the helper's (anything else, and the block's last
/// instruction, whose wait the way out's time would not see, unless the way out after it
/// can be one that has the bus told already: [`TAIL`]).
pub(super) fn pref_slow<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    let r = pref_slow_step::<P>(ctx, what, a, si, off, end);
    // SAFETY: as in `helper`.
    unsafe { (*ctx).settle_at = (*(*ctx).bus).bsc.hit_free_from() };
    r
}
}

#[inline(always)]
fn pref_slow_step<P: PhysMem>(ctx: *mut Ctx<P>, what: u32, a: u32, si: u32, off: u32, end: u32) -> u32 {
    use super::super::cache::sq;
    // SAFETY: as in `helper`.
    let c = unsafe { &mut *ctx };
    let (core, cpu, bus, q, n) = unsafe { (&mut *c.core, &mut *c.cpu, &mut *c.bus, &mut *c.q, &mut *c.n) };
    let (i, len, last, _) = site_of(what);
    // (With translation on a store queue goes where the UTLB says: the helper's.)
    if (last != 0 && what & TAIL == 0) || (bus.mmu_on() && sq::contains(a)) {
        return 2;
    }
    if !sq::contains(a) {
        let hits = c.hits;
        let line = hits.line(a);
        let hit = bus.oc[line].valid && bus.oc[line].tag == (a >> 10) & 0x7_FFFF;
        if !hits.area(a) || c.hit_ok == 0 || hit || !bus.ram_miss(line, a) {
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
    if last != 0 {
        // The block is over (as in `mem_slow`): after a flush that wrote outside memory
        // the step boundary's check is Rust's, at the clock the block's way out leaves.
        if bus.mem.io_writes() != q.io {
            c.deadline = 0;
        } else if c.deadline != 0 {
            c.deadline = c.chain_deadline(q, pending(c.pend).1);
        }
        return 0;
    }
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

host_fn! {
/// [`FastCore::ahead_fill`] for generated code: the branch of schedule `si`'s block, issued
/// `off` cycles after the entry's last issue, is taken and the line its fetch runs on into
/// is not in the cache.
fn ahead_direct<P: PhysMem>(ctx: *mut Ctx<P>, si: u32, off: u32) {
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

/// Whether `op` is an FPU instruction [`Cpu::fast_fpu`] (or FTRV's and FIPR's usual
/// cases) takes, by a call of its own ([`fpu_direct`]).
fn fpu_direct_op(op: Op) -> bool {
    matches!(
        op,
        Op::Fpu { op: FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt | FOp::Fmac | FOp::FcmpEq | FOp::FcmpGt | FOp::Fipr | FOp::Ftrv | FOp::Float | FOp::Ftrc | FOp::Fsca | FOp::Fsrra, .. }
    )
}

host_fn! {
/// [`Cpu::ftrv_usual`] and [`Cpu::fipr_usual`]: whether they did the operation.
fn ftrv_direct(cpu: *mut Cpu, n: u32, _: u32) -> u32 {
    // SAFETY: as `fpu_direct`.
    unsafe { &mut *cpu }.ftrv_usual(n as u8) as u32
}
}

host_fn! {
fn fipr_direct(cpu: *mut Cpu, n: u32, m: u32) -> u32 {
    // SAFETY: as `fpu_direct`.
    unsafe { &mut *cpu }.fipr_usual(n as u8, m as u8) as u32
}
}

host_fn! {
/// [`Cpu::fast_fpu`] for the instruction `w`: whether it did the operation.
fn fpu_direct(cpu: *mut Cpu, w: u32) -> u32 {
    // SAFETY: generated code passes the `Cpu` it runs on, which nothing else touches then.
    let cpu = unsafe { &mut *cpu };
    match decode_cached(w as u16) {
        Op::Fpu { op, n, m } => cpu.fast_fpu(op, n, m) as u32,
        _ => 0,
    }
}
}
