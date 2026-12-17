//! Generated AArch64 code for blocks (Apple silicon, ARM Linux), written with `dynasm`.
//!
//! The same functions as the x86-64 backend's, built the same way, from the same schedules
//! ([`super::super::Sched`]), calling the same Rust ([`helper`] and the rest in
//! [`super`]); see there for what a function does and why. This backend is being brought
//! up in stages, each checked against the block interpreter:
//!
//! 1. (done) The frame, the way in and out, the history and the counts, the helper and
//!    the calls for instructions that work on the registers alone ([`pure_direct`]), the
//!    branches and their ways out.
//! 2. (done) The integer instructions inline ([`int`]).
//! 3. (done) Loads and stores with the operand cache's hit inline ([`mem`]).
//! 4. (done) Chains: links, the checked way in, the indirect ways' slots and the table of
//!    targets past them, a fill made where a chain goes on ([`fill_direct`]), chains for a
//!    target that waits for a fill ([`link_wait`]).
//! 5. (done) The FPU's register moves inline ([`int`]) and its arithmetic called straight
//!    ([`fpu_direct`]); not yet: the usual single-precision cases inline, as x86-64's
//!    `fpu_fast`.
//!
//! Registers, all callee-saved (a call into Rust keeps them):
//!
//! | Register | Holds |
//! |---|---|
//! | `x19` | the `Cpu` |
//! | `x20` | the context ([`Ctx`]) |
//! | `x21` | the fetch history's next record |
//! | `x22` | the clock: the run's base plus its holds |
//! | `x23` | the operand-cache hits counted since the last flush ([`STORE_HIT`]) |
//! | `x24` | the ways' counts since the last flush ([`way_counts`]) |
//! | `x25` | the epilogue's address |
//! | `x26` | in a chain, the stub a failed check of the next block's entry leaves by |
//!
//! `x0`-`x17` are scratch; `x16` and `x17` are this file's own (calls, far offsets).
//!
//! Every jump a link changes is `ldr x16, word; br x16`, the word in the function's pool
//! (after its code), as are a slot's PC and the numbers a checked entry wants: linking
//! writes data, never an instruction, so it needs no instruction-cache flush and no jump
//! has a range to keep within.
//!
//! Executable memory: on macOS mapped with `MAP_JIT` and written only between
//! `pthread_jit_write_protect_np` calls (the thread's view of it is writable or
//! executable, never both); on Linux mapped read-write-execute. Each write is followed by
//! an instruction-cache flush of what it wrote, which AArch64 needs and x86-64 does not.

use super::super::super::cache::Stats;
use super::*;
use dynasmrt::aarch64::Aarch64Relocation;
use dynasmrt::{DynamicLabel, DynasmApi, DynasmLabelApi, VecAssembler, dynasm};

// ----- registers ------------------------------------------------------------------------

const CPU: u8 = 19;
const CTX: u8 = 20;
const RING: u8 = 21;
const CLOCK: u8 = 22;
const HITS: u8 = 23;
const COUNTS: u8 = 24;
const EPI: u8 = 25;

/// `dynasm!` for this backend's assembler.
macro_rules! a64 {
    ($a:expr; $($t:tt)*) => {
        dynasm!($a.ops ; .arch aarch64 ; $($t)*)
    };
}

// ----- executable memory ----------------------------------------------------------------

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

#[cfg(target_os = "macos")]
mod host {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn pthread_jit_write_protect_np(enabled: i32);
        fn sys_icache_invalidate(start: *mut c_void, len: usize);
    }
    /// MAP_PRIVATE | MAP_ANON | MAP_JIT.
    pub const MAP_FLAGS: i32 = 0x0002 | 0x1000 | 0x0800;

    /// This thread's view of `MAP_JIT` memory: writable (`true`) or executable.
    pub fn writable(on: bool) {
        // SAFETY: changes only this thread's view of its MAP_JIT mappings.
        unsafe { pthread_jit_write_protect_np(!on as i32) }
    }

    pub fn flush_icache(p: *mut u8, len: usize) {
        // SAFETY: the range is mapped.
        unsafe { sys_icache_invalidate(p as *mut c_void, len) }
    }
}

#[cfg(not(target_os = "macos"))]
mod host {
    unsafe extern "C" {
        fn __clear_cache(start: *mut u8, end: *mut u8);
    }
    /// MAP_PRIVATE | MAP_ANONYMOUS.
    pub const MAP_FLAGS: i32 = 0x22;

    pub fn writable(_: bool) {}

    pub fn flush_icache(p: *mut u8, len: usize) {
        // SAFETY: the range is mapped.
        unsafe { __clear_cache(p, p.add(len)) }
    }
}

/// Executable memory for generated code: the shared pieces first (the epilogue every
/// function leaves by, the way in from Rust), then the blocks' functions.
pub(crate) struct Code {
    base: *mut u8,
    size: usize,
    used: usize,
    /// The way in from Rust ([`BlockFn`]): the frame, then on to the body named.
    enter: usize,
    /// An indirect way out whose slots are all in use: its target looked up in the table
    /// of targets ([`Ind`]).
    ind: usize,
    /// Whether a way out counts the performance-counter events of its instructions (as
    /// the x86-64 backend's `Code::events`).
    pub events: bool,
    /// The operand cache's mode the hit paths are generated for ([`Hits`]): given up
    /// with it in the same way.
    pub hits: Hits,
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
        // Address space, taken up as it is written.
        const SIZE: usize = 512 << 20;
        // PROT_READ | PROT_WRITE | PROT_EXEC.
        let p = unsafe { mmap(std::ptr::null_mut(), SIZE, 7, host::MAP_FLAGS, -1, 0) };
        if p as isize == -1 {
            return None;
        }
        let mut c = Code { base: p as *mut u8, size: SIZE, used: 0, enter: 0, ind: 0, events: true, hits: Hits::default() };
        let mut a = Asm::new(0, true);
        a.flush_hits::<P>();
        a64!(a
            ; ldp x25, x26, [sp, 64]
            ; ldp x23, x24, [sp, 48]
            ; ldp x21, x22, [sp, 32]
            ; ldp x19, x20, [sp, 16]
            ; ldp x29, x30, [sp], 96
            ; ret
        );
        let epi = c.put(&a.finish())?;
        // The way in: (cpu, ctx, body) in x0, x1, x2.
        let mut a = Asm::new(0, true);
        a64!(a
            ; stp x29, x30, [sp, -96]!
            ; mov x29, sp
            ; stp x19, x20, [sp, 16]
            ; stp x21, x22, [sp, 32]
            ; stp x23, x24, [sp, 48]
            ; stp x25, x26, [sp, 64]
            ; mov x19, x0
            ; mov x20, x1
            ; mov x23, xzr
            ; mov x24, xzr
        );
        a.mov64(EPI, c.base as u64 + epi as u64);
        a.ld64(RING, CTX, offset_of!(Ctx<P>, ring));
        a.reload_clock::<P>();
        a64!(a; br x2);
        c.enter = c.put(&a.finish())?;
        // The lookup (the target in w0, its [`ind_key`] in w1, the way's stub in x3; x26 is
        // where the target's checks go if one fails): the target's checked entry from the
        // table, else out by the stub, as a way not linked. The slot is [`ind_slot`]'s.
        const { assert!(std::mem::size_of::<Ind>() == 16) };
        let mut a = Asm::new(0, true);
        a64!(a
            ; lsl w2, w1, 13
            ; eor w2, w2, w0
        );
        a.mov32(4, 0x9E37_79B1);
        a64!(a
            ; mul w2, w2, w4
            ; lsr w2, w2, 32 - IND_BITS
        );
        a.ld64(4, CTX, offset_of!(Ctx<P>, ind));
        a64!(a
            ; add x4, x4, x2, lsl 4
            ; ldp w5, w6, [x4]
            ; cmp w5, w0
            ; ccmp w6, w1, 0, eq
            ; b.ne >miss
            ; ldr x16, [x4, 8]
            ; br x16
            ; miss:
            ; br x3
        );
        c.ind = c.put(&a.finish())?;
        Some(c)
    }

    pub fn used(&self) -> usize {
        self.used
    }

    fn room(&self, len: usize) -> bool {
        self.used + len + 16 <= self.size
    }

    /// `bytes` written at the next free place (16-byte aligned): their offset.
    fn put(&mut self, bytes: &[u8]) -> Option<usize> {
        let at = self.used.next_multiple_of(16);
        if at + bytes.len() > self.size {
            return None;
        }
        host::writable(true);
        // SAFETY: within the mapping, past everything that can run.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(at), bytes.len()) };
        host::writable(false);
        host::flush_icache(unsafe { self.base.add(at) }, bytes.len());
        self.used = at + bytes.len();
        Some(at)
    }

    fn addr(&self, at: usize) -> usize {
        self.base as usize + at
    }

    /// The address the next [`Code::put`] puts its bytes at.
    fn next(&self) -> usize {
        self.addr(self.used.next_multiple_of(16))
    }

    /// Write a word of a function's pool (at the address `at`). Only data changes, which
    /// the code loads (`ldr`): no instruction is rewritten, so no cache needs a flush.
    fn patch32(&mut self, at: usize, v: u32) {
        debug_assert!(at >= self.base as usize && at + 4 <= self.addr(self.used));
        host::writable(true);
        // SAFETY: inside the mapping (above), 4-byte aligned in a pool; nothing runs
        // generated code while it is patched.
        unsafe { (at as *mut u32).write(v) };
        host::writable(false);
    }

    fn patch64(&mut self, at: usize, v: u64) {
        debug_assert!(at >= self.base as usize && at + 8 <= self.addr(self.used));
        host::writable(true);
        // SAFETY: as in `patch32`, 8-byte aligned.
        unsafe { (at as *mut u64).write(v) };
        host::writable(false);
    }
}

// ----- the code's facts that Rust keeps -------------------------------------------------

/// A block's code for one schedule: its body, which Rust enters by `entry` (the same for
/// all: the way in), and the checked entry a chain from another block's way out comes in
/// by (`checked`: `CPU`, `CTX`, `RING` set up, `CLOCK` at the block's base, x26 where to go
/// if a check fails). `wants` is the first of `checks` words in its pool that the checks
/// want in the instruction cache's lines (4 bytes apart).
#[derive(Clone, Copy)]
pub(crate) struct Compiled {
    pub entry: BlockFn,
    pub body: usize,
    pub checked: usize,
    pub wants: usize,
    pub checks: u8,
    /// Where a check that fails goes, and (0: none) the first of the [`WAIT_SLOTS`] slots
    /// for targets that wait for a fill ([`link_wait`]): pairs of pool words, the cycle the
    /// target is due after the wait (all ones: not in use) and where the slot leads.
    pub fail: usize,
    pub waits: usize,
}

/// The slots a checked entry has for a target due while a line is going into the
/// instruction cache.
const WAIT_SLOTS: usize = 4;

/// The instruction-cache slots an indirect way out has for its targets.
const IC_SLOTS: usize = 4;

/// The targets an indirect way out keeps a note of (for `link`'s `again`).
const TARGETS: usize = 256;

/// A way out of a compiled block that can be chained into its successor. Its jump is
/// `ldr x16, jmp; br x16`, so linking writes `jmp` (a word of its pool); an indirect way
/// (a target in a register) first compares the target with its slots' PCs and jumps by
/// their words.
pub(crate) struct LinkSite {
    /// The way's cycles and its last issue's offset in its block (none: the bus has been
    /// told), as its stub has them ([`fill_direct`]).
    pub cyc: u64,
    pub last: Option<u32>,
    /// The pipeline's state the way leaves (the entry state of what it chains into).
    pub carry: u32,
    /// The pool word the way jumps by.
    jmp: usize,
    /// An indirect way's slots: the pool words of each one's PC and of where it jumps,
    /// and how many are in use.
    slots: Vec<(usize, usize)>,
    used: usize,
    /// What it is linked to: each target's PC, its block (plus one) and its slot.
    to: Vec<(u32, usize, usize)>,
    /// Its stub: where it leads while it is not linked.
    stub: usize,
    /// For an indirect way: its piece that looks the target up in the table ([`Ind`])
    /// once its slots are all in use, made when first needed, and whether the way leads
    /// there now.
    tramp: Option<usize>,
    hashed: bool,
}

/// Link the way out `site` into `t`: it leads to `t`'s checked entry, whose wanted
/// numbers are written as the cache holds them now. With `again`, in place of the chain
/// it has to `t`'s PC. Whether it was linked (an indirect way's slots may all be in use).
pub(crate) fn link(code: &mut Code, site: &mut LinkSite, t: &Target, again: bool, ind: &mut [Ind]) -> bool {
    let known = site.to.iter().position(|x| x.0 == t.pc);
    if !site.slots.is_empty() && known.is_none() && again {
        return false;
    }
    debug_assert_eq!(t.checks.len(), t.code.checks as usize);
    for (k, &(_, want)) in t.checks.iter().enumerate() {
        code.patch32(t.code.wants + 4 * k, want);
    }
    let thunk = t.code.checked as u64;
    if site.slots.is_empty() {
        code.patch64(site.jmp, thunk);
        site.to.clear();
        site.to.push((t.pc, t.bi + 1, 0));
        return true;
    }
    let slot = match known {
        Some(k) => Some(site.to[k].2).filter(|&s| s != usize::MAX),
        None if site.used < site.slots.len() => {
            site.used += 1;
            Some(site.used - 1)
        }
        None => None,
    };
    match slot {
        Some(slot) => {
            let (pc, to) = site.slots[slot];
            code.patch64(to, thunk);
            code.patch32(pc, t.pc);
        }
        None => {
            // Into the table, the way leading to it past its slots. (A way leaves in one
            // FPSCR mode, so all its targets have the same key.)
            let Some(key) = ind_key(site.carry, t.mode) else { return false };
            if site.tramp.is_none() {
                let mut a = Asm::new(0, true);
                a.mov32(1, key);
                a.mov64(3, site.stub as u64);
                a.mov64(16, code.addr(code.ind) as u64);
                a64!(a; br x16);
                let Some(at) = code.put(&a.finish()) else { return false };
                site.tramp = Some(code.addr(at));
            }
            if !site.hashed {
                code.patch64(site.jmp, site.tramp.expect("made above") as u64);
                site.hashed = true;
            }
            ind[ind_slot(t.pc, key)] = Ind { pc: t.pc, carry: key, code: t.code.checked };
        }
    }
    let entry = (t.pc, t.bi + 1, slot.unwrap_or(usize::MAX));
    match known {
        Some(k) => site.to[k] = entry,
        None if site.to.len() < TARGETS => site.to.push(entry),
        None => {}
    }
    true
}

/// Undo `site`'s chains: it leads to its stub again, as when its function was generated.
pub(crate) fn unlink(code: &mut Code, site: &mut LinkSite) {
    code.patch64(site.jmp, site.stub as u64);
    for &(pc, to) in &site.slots {
        code.patch32(pc, NO_PC);
        code.patch64(to, site.stub as u64);
    }
    site.used = 0;
    site.to.clear();
    site.hashed = false;
}

/// The link a way's stub (as a failed check of a chain reaches it, by x26) says was taken:
/// the word just before it ([`leave`]).
#[inline(always)]
pub(crate) fn stub_id(stub: usize) -> u32 {
    // SAFETY: the word before a stub's way in for a failed check, in its function.
    unsafe { ((stub - 4) as *const u32).read() }
}

/// A chain from `f`'s checked entry, for a target that is due `later` cycles from the
/// clock once it has waited `wait` cycles for the fill going in, into `to`: the same
/// block's code for the state with the target due then (its last issue `last` cycles from
/// the clock, the block at `pc`). What Rust does on that entry
/// ([`FastCore::target_wait`], `run_block`), as the x86-64 backend's `link_wait`. Whether
/// there is such a chain now.
pub(crate) fn link_wait<P: PhysMem>(code: &mut Code, f: &Compiled, later: u8, late_by: u8, wait: u8, to: &Compiled, last: u32, pc: u32) -> bool {
    if f.waits == 0 {
        return false;
    }
    let mut free = None;
    for k in 0..WAIT_SLOTS {
        let slot = f.waits + 16 * k;
        // SAFETY: the slot's word in `f`'s pool.
        match unsafe { (slot as *const u64).read() } {
            v if v == later as u64 => return true,
            u64::MAX if free.is_none() => free = Some(slot),
            _ => {}
        }
    }
    let Some(slot) = free else { return false };
    let mut a = Asm::new(0, true);
    // Its last issue before the deadline, and room in the fetch history (else Rust's).
    a.add_imm(0, CLOCK, last as u64);
    a.ld64(1, CTX, offset_of!(Ctx<P>, deadline));
    a64!(a
        ; cmp x0, x1
        ; b.hs >fail
    );
    a.ld64(1, CTX, offset_of!(Ctx<P>, hist_limit));
    a64!(a
        ; cmp X(RING), x1
        ; b.hs >fail
    );
    a.add_imm(0, CLOCK, later as u64 - 1 + late_by as u64);
    a.ld64(1, CTX, offset_of!(Ctx<P>, core));
    a.st64(1, offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 0), 0);
    a.mov32(3, pc & !3);
    a.st32(1, offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 1), 3);
    a.mov64(0, 1);
    a.add_to(1, offset_of!(FastCore, stats) + offset_of!(FastStats, waits), 0);
    // The wait counted as the cache's, not the branch's.
    let events = |m: usize| offset_of!(Pipeline, events) + 8 * m;
    a.ld64(2, CTX, offset_of!(Ctx<P>, pipe));
    a.mov64(0, wait as u64);
    a.add_to(2, events(super::super::super::timing::mode::HOLD_IC), 0);
    a64!(a; neg x0, x0);
    a.add_to(2, events(super::super::super::timing::mode::WAIT_BRANCH), 0);
    a.mov64(16, to.body as u64);
    a64!(a
        ; br x16
        ; fail:
    );
    a.mov64(16, f.fail as u64);
    a64!(a; br x16);
    let Some(at) = code.put(&a.finish()) else { return false };
    // (The slot's jump first: its cycle makes it live.)
    code.patch64(slot + 8, code.addr(at) as u64);
    code.patch64(slot, later as u64);
    true
}

/// An empty slot's PC: odd, so no target is it.
const NO_PC: u32 = 1;

// ----- the assembler --------------------------------------------------------------------

/// A function being generated: its code, the history records written since `RING` last
/// moved (`hist`), its schedule's number, whether its ways out count events, its pool's
/// words and its ways out.
struct Asm {
    ops: VecAssembler<Aarch64Relocation>,
    hist: u32,
    si: u32,
    events: bool,
    hits: Hits,
    pool: Vec<Word>,
    outs: Vec<WayOut>,
}

/// A word of a function's pool (after its code): what it holds as the function is put in.
struct Word {
    at: DynamicLabel,
    wide: bool,
    value: Value,
}

#[derive(Clone, Copy)]
enum Value {
    Const(u64),
    /// The address of a place in the function.
    Here(DynamicLabel),
}

/// The widths of the loads and stores [`Asm::mem`] makes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum W {
    X,
    W,
    B,
}

impl Asm {
    fn new(si: u32, events: bool) -> Self {
        Asm { ops: VecAssembler::new(0), hist: 0, si, events, hits: Hits::default(), pool: Vec::new(), outs: Vec::new() }
    }

    fn finish(self) -> Vec<u8> {
        self.ops.finalize().expect("labels all defined")
    }

    /// A new word of the pool (4 bytes, or 8 if `wide`): its label.
    fn word(&mut self, wide: bool, value: Value) -> DynamicLabel {
        let at = self.ops.new_dynamic_label();
        self.pool.push(Word { at, wide, value });
        at
    }

    /// The pool after the code (the 4-byte words first, in the order made, then the
    /// 8-byte ones aligned), and the function's bytes as they are to be put at `base`:
    /// with each word's value, and where each label is.
    fn finish_at(mut self, base: usize) -> (Vec<u8>, impl Fn(DynamicLabel) -> usize) {
        let pool = std::mem::take(&mut self.pool);
        for w in pool.iter().filter(|w| !w.wide) {
            let l = w.at;
            a64!(self; =>l; .u32 0);
        }
        a64!(self; .align 8);
        for w in pool.iter().filter(|w| w.wide) {
            let l = w.at;
            a64!(self; =>l; .u64 0);
        }
        let labels = self.ops.labels().clone();
        let place = move |l: DynamicLabel| base + labels.resolve_dynamic(l).expect("label defined").0;
        let mut bytes = self.finish();
        for w in &pool {
            let v = match w.value {
                Value::Const(v) => v,
                Value::Here(l) => place(l) as u64,
            };
            let o = place(w.at) - base;
            if w.wide {
                bytes[o..o + 8].copy_from_slice(&v.to_le_bytes());
            } else {
                bytes[o..o + 4].copy_from_slice(&(v as u32).to_le_bytes());
            }
        }
        (bytes, place)
    }

    /// `rd` = `v`, in as few `movz`/`movk` as its halfwords need.
    fn mov64(&mut self, rd: u8, v: u64) {
        a64!(self; movz X(rd), (v & 0xFFFF) as u32);
        for k in 1..4u32 {
            let h = (v >> (16 * k) & 0xFFFF) as u32;
            if h != 0 {
                match k {
                    1 => a64!(self; movk X(rd), h, lsl 16),
                    2 => a64!(self; movk X(rd), h, lsl 32),
                    _ => a64!(self; movk X(rd), h, lsl 48),
                }
            }
        }
    }

    /// `wd` = `v`.
    fn mov32(&mut self, rd: u8, v: u32) {
        a64!(self; movz W(rd), v & 0xFFFF);
        if v >> 16 != 0 {
            a64!(self; movk W(rd), v >> 16, lsl 16);
        }
    }

    /// `xd` = `xn` + `v`.
    fn add_imm(&mut self, rd: u8, rn: u8, v: u64) {
        if v < 1 << 12 {
            let v = v as u32;
            a64!(self; add XSP(rd), XSP(rn), v);
        } else {
            self.mov64(17, v);
            a64!(self; add X(rd), X(rn), x17);
        }
    }

    /// A load (`store` false) or store of `rt` at `[base + off]`, of width `w`. An offset
    /// the instruction cannot hold goes through x17.
    fn mem(&mut self, store: bool, w: W, rt: u8, base: u8, off: usize) {
        let size = match w {
            W::X => 8,
            W::W => 4,
            W::B => 1,
        };
        let (base, off) = if off % size == 0 && off / size < 4096 {
            (base, off as u32)
        } else {
            self.mov64(17, off as u64);
            a64!(self; add x17, X(base), x17);
            (17, 0)
        };
        match (store, w) {
            (false, W::X) => a64!(self; ldr X(rt), [X(base), off]),
            (false, W::W) => a64!(self; ldr W(rt), [X(base), off]),
            (false, W::B) => a64!(self; ldrb W(rt), [X(base), off]),
            (true, W::X) => a64!(self; str X(rt), [X(base), off]),
            (true, W::W) => a64!(self; str W(rt), [X(base), off]),
            (true, W::B) => a64!(self; strb W(rt), [X(base), off]),
        }
    }

    fn ld64(&mut self, rt: u8, base: u8, off: usize) {
        self.mem(false, W::X, rt, base, off);
    }
    fn st64(&mut self, base: u8, off: usize, rt: u8) {
        self.mem(true, W::X, rt, base, off);
    }
    fn ld32(&mut self, rt: u8, base: u8, off: usize) {
        self.mem(false, W::W, rt, base, off);
    }
    fn st32(&mut self, base: u8, off: usize, rt: u8) {
        self.mem(true, W::W, rt, base, off);
    }
    fn st8(&mut self, base: u8, off: usize, rt: u8) {
        self.mem(true, W::B, rt, base, off);
    }

    /// `[base + off]` += `xr` (64 bits; x16 is the sum).
    fn add_to(&mut self, base: u8, off: usize, rr: u8) {
        self.ld64(16, base, off);
        a64!(self; add x16, x16, X(rr));
        self.st64(base, off, 16);
    }

    /// A call of the Rust function at `f` (its arguments set up).
    fn call(&mut self, f: usize) {
        self.mov64(16, f as u64);
        a64!(self; blr x16);
    }
}

/// The offset of a field of the run in the context.
fn run_at<P: PhysMem>(f: usize) -> usize {
    run_off::<P>(f) as usize
}

impl Asm {
    /// The clock from the run: its base plus its holds.
    fn reload_clock<P: PhysMem>(&mut self) {
        self.ld64(CLOCK, CTX, run_at::<P>(offset_of!(Run, base)));
        self.ld64(0, CTX, run_at::<P>(offset_of!(Run, held)));
        a64!(self; add X(CLOCK), X(CLOCK), x0);
    }

    /// The history's record of an issue `off` cycles after the clock's base, at the next
    /// free place after `RING`.
    fn count(&mut self, off: u32) {
        self.add_imm(0, CLOCK, off as u64);
        self.st64(RING, 8 * self.hist as usize, 0);
        self.hist += 1;
    }

    /// `RING` past the records written.
    fn flush_hist(&mut self) {
        if self.hist > 0 {
            let bytes = 8 * self.hist;
            a64!(self; add XSP(RING), XSP(RING), bytes);
            self.hist = 0;
        }
    }

    /// The counts kept in registers (`HITS`, `COUNTS`) added to where they are kept, as the
    /// x86-64 backend's `flush_hits`: before anything that may read them, and on the way
    /// out. Leaves x0.
    fn flush_hits<P: PhysMem>(&mut self) {
        let stats = offset_of!(CacheBus<P>, stats);
        self.ld64(1, CTX, offset_of!(Ctx<P>, bus));
        // The stores' hits (high half) and all of them (low half).
        a64!(self
            ; lsr x2, X(HITS), 32
            ; mov w3, W(HITS)
        );
        self.add_to(1, stats + offset_of!(Stats, oc_hits), 3);
        self.add_to(1, stats + offset_of!(Stats, oc_store_hits), 2);
        a64!(self; mov X(HITS), xzr);
        // The instructions, and their fetches (instruction-cache hits) with the ways' own.
        const { assert!(COUNT_BITS == 10) };
        a64!(self
            ; and w3, W(COUNTS), 0x3FF
            ; ubfx w2, W(COUNTS), 10, 10
            ; add x2, x2, x3
        );
        self.add_to(1, stats + offset_of!(Stats, ic_hits), 2);
        // The run's count of instructions is the CPU's as the block in hand began.
        self.add_to(CTX, run_at::<P>(offset_of!(Run, insns0)), 3);
        self.ld64(4, CTX, offset_of!(Ctx<P>, core));
        self.add_to(4, offset_of!(FastCore, stats) + offset_of!(FastStats, instructions), 3);
        // The steps, to the quiet run's count and off what it has left.
        a64!(self; lsr w2, W(COUNTS), 20);
        self.ld64(5, CTX, offset_of!(Ctx<P>, n));
        self.add_to(5, 0, 2);
        self.ld64(16, CTX, offset_of!(Ctx<P>, room));
        a64!(self
            ; sub x16, x16, x2
            ; mov X(COUNTS), xzr
        );
        self.st64(CTX, offset_of!(Ctx<P>, room), 16);
    }

    /// The run's clock base from the clock (the clock less the holds).
    fn set_base<P: PhysMem>(&mut self) {
        self.ld64(1, CTX, run_at::<P>(offset_of!(Run, held)));
        a64!(self; sub x1, X(CLOCK), x1);
        self.st64(CTX, run_at::<P>(offset_of!(Run, base)), 1);
    }

    /// Leave the function with the status in w0 if it is not 0 ([`GO_ON`]).
    fn out_unless_go_on(&mut self) {
        a64!(self
            ; cbz w0, >go_on
            ; br X(EPI)
            ; go_on:
        );
    }

    /// Instruction `i` by the helper: the history and the counts to where Rust keeps them,
    /// the call, out if it says so, and the history's place and the clock back (the
    /// helper may have held the bus).
    fn call_helper<P: PhysMem>(&mut self, i: usize, helper: usize) {
        self.flush_hist();
        self.set_base::<P>();
        self.flush_hits::<P>();
        self.st64(CTX, offset_of!(Ctx<P>, ring), RING);
        a64!(self; mov x0, X(CTX));
        self.mov32(1, i as u32);
        self.mov32(2, self.si);
        self.call(helper);
        self.out_unless_go_on();
        self.ld64(RING, CTX, offset_of!(Ctx<P>, ring));
        self.reload_clock::<P>();
    }

    /// An FPU instruction [`fpu_direct_op`] takes, at issue offset `off`: by a call of
    /// [`fpu_direct`] (FTRV's and FIPR's usual cases, single precision, by their own), and
    /// the helper's if that declines.
    fn fpu_call<P: PhysMem>(&mut self, op: Op, w: u16, mode: u32, off: u32, i: usize, helper: usize) {
        self.flush_hist();
        a64!(self; mov x0, X(CPU));
        match op {
            Op::Fpu { op: FOp::Ftrv, n, .. } if mode & fpscr::PR == 0 => {
                self.mov32(1, n as u32);
                self.call(ftrv_direct as *const () as usize);
            }
            Op::Fpu { op: FOp::Fipr, n, m } if mode & fpscr::PR == 0 => {
                self.mov32(1, n as u32);
                self.mov32(2, m as u32);
                self.call(fipr_direct as *const () as usize);
            }
            _ => {
                self.mov32(1, w as u32);
                self.call(fpu_direct as *const () as usize);
            }
        }
        let (slow, done) = (self.ops.new_dynamic_label(), self.ops.new_dynamic_label());
        a64!(self; cbz w0, =>slow);
        self.count(off);
        self.flush_hist();
        a64!(self
            ; b =>done
            ; =>slow
        );
        self.call_helper::<P>(i, helper);
        a64!(self; =>done);
    }

    /// The instruction `w`, one [`pure_op`] says works on the registers alone.
    fn pure_call<P: PhysMem>(&mut self, w: u16) {
        a64!(self; mov x0, X(CTX));
        self.mov32(1, w as u32);
        self.call(pure_direct::<P> as *const () as usize);
    }
}

// ----- instructions ---------------------------------------------------------------------

mod int;
mod mem;
use int::inline;
use mem::mem_op;

/// The address of instruction `i` of `b`.
fn pc_at(b: &Block, i: usize) -> u32 {
    b.pc.wrapping_add(2 * i as u32)
}

/// Whether instruction `i` of `b` runs without the helper: the branch and its slot only if
/// [`branch_compiled`].
fn runs_inline(b: &Block, i: usize) -> bool {
    if b.br.is_some_and(|br| i >= br) {
        return branch_compiled(b);
    }
    inline(b.ops[i], pc_at(b, i), mode_at(b, i), None) || mem_form(b.ops[i], pc_at(b, i), mode_at(b, i)).is_some() || fpu_direct_op(b.ops[i]) || pure_op(b.ops[i])
}

/// Whether `b` is worth a function: some instruction runs without the helper.
pub(crate) fn worth(b: &Block) -> bool {
    (0..b.ops.len()).any(|i| runs_inline(b, i))
}

/// Instruction `i` of the body (not the branch or its slot).
fn op<P: PhysMem>(a: &mut Asm, b: &Block, s: &Sched, i: usize, helper: usize) {
    if inline(b.ops[i], pc_at(b, i), mode_at(b, i), None) {
        a.count(s.off[i]);
        inline(b.ops[i], pc_at(b, i), mode_at(b, i), Some(a));
    } else if pure_op(b.ops[i]) {
        a.count(s.off[i]);
        a.pure_call::<P>(b.words[i]);
    } else if let Some(f) = mem_form(b.ops[i], pc_at(b, i), mode_at(b, i)) {
        mem_op::<P>(a, &f, i, b.br.is_none() && i + 1 == b.ops.len(), s, helper);
    } else if fpu_direct_op(b.ops[i]) {
        a.fpu_call::<P>(b.ops[i], b.words[i], mode_at(b, i), s.off[i], i, helper);
    } else {
        a.call_helper::<P>(i, helper);
    }
}

// ----- ways out -------------------------------------------------------------------------

/// Where a way out goes.
#[derive(Clone, Copy)]
enum Next {
    At(u32),
    /// The run's target (`Run::target`).
    Target,
}

/// A way out of a function being generated, to be made a [`LinkSite`]: its stub (and the
/// way into it for a chain whose checks failed), its pool's jump and slots, and what its
/// stub writes.
struct WayOut {
    failed: DynamicLabel,
    stub: DynamicLabel,
    jmp: DynamicLabel,
    slots: Vec<(DynamicLabel, DynamicLabel)>,
    cyc: u64,
    carry: u32,
    last: Option<u32>,
    next: Next,
}

/// A way out of the block: its counts and events, the clock moved to the next block's
/// base, and the chain: into the next block's checked entry once linked, until then its
/// stub ([`leave`]). `last` is the offset of the last instruction the way ran if it ran
/// without the helper (else the helper has set the bus's last issue); `k` the
/// instructions the way ran (each a fetch), `fetch` whether it fetches one more, `steps`
/// the steps they were.
#[allow(clippy::too_many_arguments)]
fn exit<P: PhysMem>(a: &mut Asm, w: &Way, last: Option<u32>, next: Next, fetch: bool, k: u32, steps: u32) {
    a.mov32(0, way_counts(k, fetch, steps));
    a64!(a; add W(COUNTS), W(COUNTS), w0);
    // The schedule's events (only while a performance counter runs): several as their set.
    if !a.events {
    } else if let Some(v) = w.set {
        a.ld64(1, CTX, offset_of!(Ctx<P>, evc));
        a.mov64(0, 1);
        a.add_to(1, 8 * v as usize, 0);
    } else if !w.events.is_empty() {
        a.ld64(1, CTX, offset_of!(Ctx<P>, pipe));
        for &(m, d) in &w.events {
            a.mov64(0, d);
            a.add_to(1, offset_of!(Pipeline, events) + 8 * m as usize, 0);
        }
    }
    a.flush_hist();
    // The run is the next block's: the clock moves to its base (the holds stay). And where
    // the next block's checks go if one fails, in x26.
    a.add_imm(CLOCK, CLOCK, w.cyc);
    let (failed, stub) = (a.ops.new_dynamic_label(), a.ops.new_dynamic_label());
    a64!(a; adr x26, =>failed);
    // For a target in a register, the targets linked so far; then the link.
    let mut slots = Vec::new();
    if let Next::Target = next {
        a.ld32(0, CTX, run_at::<P>(offset_of!(Run, target)));
        for _ in 0..IC_SLOTS {
            let (pc, to) = (a.word(false, Value::Const(NO_PC as u64)), a.word(true, Value::Here(stub)));
            a64!(a
                ; ldr w1, =>pc
                ; cmp w0, w1
                ; b.ne >other
                ; ldr x16, =>to
                ; br x16
                ; other:
            );
            slots.push((pc, to));
        }
    }
    let jmp = a.word(true, Value::Here(stub));
    a64!(a
        ; ldr x16, =>jmp
        ; br x16
    );
    a.outs.push(WayOut { failed, stub, jmp, slots, cyc: w.cyc, carry: w.carry, last, next });
}

/// A way's stub, where it leads while it is not linked (and its way in for a chain whose
/// checks failed): which link was taken (`id`, with [`FAILED`] for the second), then out of
/// generated code, the state written as the block interpreter's `finish` writes it.
fn leave<P: PhysMem>(a: &mut Asm, w: &WayOut, id: u32) {
    let failed = w.failed;
    let stub = w.stub;
    // (The link, for [`stub_id`]; nothing runs into it: the code before leaves.)
    a64!(a
        ; .u32 id | FAILED
        ; =>failed
    );
    a.mov32(0, id | FAILED);
    a64!(a
        ; b >link
        ; =>stub
    );
    a.mov32(0, id);
    a64!(a; link:);
    a.st32(CTX, offset_of!(Ctx<P>, link), 0);
    // Where the way goes.
    match w.next {
        Next::At(pc) => a.mov32(0, pc),
        Next::Target => a.ld32(0, CTX, run_at::<P>(offset_of!(Run, target))),
    }
    a.st32(CPU, offset_of!(Cpu, pc), 0);
    // The clock back at this block's base, and the fetch history's place.
    if w.cyc != 0 {
        a.mov64(0, w.cyc);
        a64!(a; sub X(CLOCK), X(CLOCK), x0);
    }
    a.st64(CTX, offset_of!(Ctx<P>, ring), RING);
    // The CPU's count of instructions: the run's and the ways' since, this one's among them.
    a64!(a; and x0, X(COUNTS), 0x3FF);
    a.ld64(1, CTX, run_at::<P>(offset_of!(Run, insns0)));
    a64!(a; add x0, x0, x1);
    a.st64(CPU, offset_of!(Cpu, insns), 0);
    // The way's last issue, for the bus's time.
    if let Some(o) = w.last {
        a.add_imm(0, CLOCK, o as u64);
        a.st64(CTX, run_at::<P>(offset_of!(Run, last_now)), 0);
        a.st8(CTX, run_at::<P>(offset_of!(Run, last_set)), 31);
    }
    // The run's base, and the core's clock, state and holds after the way.
    a.set_base::<P>();
    a.add_imm(1, 1, w.cyc);
    a.ld64(2, CTX, offset_of!(Ctx<P>, core));
    a.st64(2, offset_of!(FastCore, cyc), 1);
    a.mov32(0, w.carry);
    a.st32(2, offset_of!(FastCore, carry), 0);
    a.ld64(0, CTX, run_at::<P>(offset_of!(Run, held)));
    a.st64(2, offset_of!(FastCore, held), 0);
    a.mov32(0, 1);
    a.st8(2, offset_of!(FastCore, fast_valid), 0);
    a.st8(2, offset_of!(FastCore, pipe_valid), 31);
    a.mov32(0, EXIT);
    a64!(a; br X(EPI));
}

/// Instruction `j`, the slot of a taken branch (no step of its own) that goes to `target`
/// (`None`: the one in `Run::target` already): inline, or by a call, or by the helper,
/// which runs it as the block interpreter runs a taken branch's slot.
fn slot<P: PhysMem>(a: &mut Asm, b: &Block, s: &Sched, j: usize, target: Option<u32>, helper: usize) {
    if inline(b.ops[j], pc_at(b, j), mode_at(b, j), None) {
        a.count(s.off[j]);
        inline(b.ops[j], pc_at(b, j), mode_at(b, j), Some(a));
        return;
    }
    let taken = run_at::<P>(offset_of!(Run, taken));
    a.mov32(0, 1);
    a.st8(CTX, taken, 0);
    if let Some(t) = target {
        a.mov32(0, t);
        a.st32(CTX, run_at::<P>(offset_of!(Run, target)), 0);
    }
    if pure_op(b.ops[j]) {
        a.count(s.off[j]);
        a.pure_call::<P>(b.words[j]);
    } else if let Some(f) = mem_form(b.ops[j], pc_at(b, j), mode_at(b, j)) {
        mem_op::<P>(a, &f, j, true, s, helper);
    } else if fpu_direct_op(b.ops[j]) {
        a.fpu_call::<P>(b.ops[j], b.words[j], mode_at(b, j), s.off[j], j, helper);
    } else {
        a.call_helper::<P>(j, helper);
    }
    a.st8(CTX, taken, 31);
}

/// The taken branch's part for the line its fetch runs on into (`ahead`: its place in
/// [`Ctx::ident`] and its key): if the line is not in the cache, the fill it starts
/// ([`ahead_direct`]). The branch's history record is written, not yet passed by `RING`.
fn ahead_check<P: PhysMem>(a: &mut Asm, ahead: Option<(usize, u32)>, off: u32) {
    let Some((i, key)) = ahead else { return };
    a.ld64(0, CTX, offset_of!(Ctx<P>, ident));
    a.ld32(1, 0, 4 * i);
    a.mov32(2, key);
    a64!(a
        ; cmp w1, w2
        ; b.eq >held
    );
    a.add_imm(0, RING, 8 * a.hist as u64);
    a.st64(CTX, offset_of!(Ctx<P>, ring), 0);
    a.set_base::<P>();
    a.st64(CTX, offset_of!(Ctx<P>, pend), COUNTS);
    a64!(a; mov x0, X(CTX));
    a.mov32(1, a.si);
    a.mov32(2, off);
    a.call(ahead_direct::<P> as *const () as usize);
    a64!(a; held:);
}

/// `b`'s branch at `br` (and its slot): the ways out, each with the state the schedule
/// gives it. PR is written for the subroutine calls before the slot, the target saved
/// before it too.
fn branch<P: PhysMem>(a: &mut Asm, b: &Block, s: &Sched, br: usize, ahead: Option<(usize, u32)>, helper: usize) {
    let at = b.pc.wrapping_add(2 * br as u32);
    let pc4 = at.wrapping_add(4);
    let op = b.ops[br];
    let last = s.off[b.ops.len() - 1];
    let len = b.ops.len() as u32;
    let way = |k: usize| s.ways[k].as_ref().expect("a way out the schedule has");
    let pr = offset_of!(Cpu, pr);
    let target = run_at::<P>(offset_of!(Run, target));
    a.count(s.off[br]);
    match op {
        Op::Bt { disp } | Op::BtS { disp } | Op::Bf { disp } | Op::BfS { disp } => {
            // Taken when T is 1 for BT and BT/S, 0 for BF and BF/S.
            let to = pc4.wrapping_add(disp as u32);
            a.ld32(0, CPU, sr_off());
            if matches!(op, Op::Bt { .. } | Op::BtS { .. }) {
                a64!(a; tbz w0, 0, >not_taken);
            } else {
                a64!(a; tbnz w0, 0, >not_taken);
            }
            // The records still to place are the same on both paths.
            let pending = a.hist;
            ahead_check::<P>(a, ahead, s.off[br]);
            if b.delayed {
                slot::<P>(a, b, s, br + 1, Some(to), helper);
            }
            // A taken BT or BF over one instruction fetches the instruction it skips.
            exit::<P>(a, way(1), Some(last), Next::At(to), b.skip.is_some(), len, br as u32 + 1);
            a64!(a; not_taken:);
            a.hist = pending;
            // Not taken: a delayed branch's slot is the next step, and its fetch is made here.
            exit::<P>(a, way(0), Some(s.off[br]), Next::At(at.wrapping_add(2)), b.delayed, br as u32 + 1, br as u32 + 1);
        }
        _ => {
            let link = |a: &mut Asm| {
                a.mov32(0, pc4);
                a.st32(CPU, pr, 0);
            };
            let next = match op {
                Op::Bra { disp } => Next::At(pc4.wrapping_add(disp as u32)),
                Op::Bsr { disp } => {
                    link(a);
                    Next::At(pc4.wrapping_add(disp as u32))
                }
                Op::Braf { n } | Op::Bsrf { n } => {
                    if matches!(op, Op::Bsrf { .. }) {
                        link(a);
                    }
                    a.ld32(0, CPU, reg(n));
                    a.mov32(1, pc4);
                    a64!(a; add w0, w0, w1);
                    a.st32(CTX, target, 0);
                    Next::Target
                }
                Op::Jmp { n } | Op::Jsr { n } => {
                    // The target before PR is written (n is never PR).
                    a.ld32(0, CPU, reg(n));
                    a.st32(CTX, target, 0);
                    if matches!(op, Op::Jsr { .. }) {
                        link(a);
                    }
                    Next::Target
                }
                _ => {
                    // RTS
                    a.ld32(0, CPU, pr);
                    a.st32(CTX, target, 0);
                    Next::Target
                }
            };
            ahead_check::<P>(a, ahead, s.off[br]);
            if b.delayed {
                let to = match next {
                    Next::At(t) => Some(t),
                    Next::Target => None,
                };
                slot::<P>(a, b, s, br + 1, to, helper);
            }
            exit::<P>(a, way(1), Some(last), next, false, len, br as u32 + 1);
        }
    }
}

// ----- a block's function ---------------------------------------------------------------

/// Generate `b`'s function for schedule `s` (number `si`), its helper `helper`: the checked
/// entry for chains (the places in [`Ctx::ident`] of the block's `lines`, and the
/// target's fetch `due`), the body, the stubs and the pool. Its ways out that can be
/// chained are added to `sites` (their index is the link's id).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile<P: PhysMem>(code: &mut Code, b: &Block, s: &Sched, si: usize, lines: &[usize], due: Option<u8>, late: u8, ahead: Option<(usize, u32)>, helper: usize, sites: &mut Vec<LinkSite>) -> Option<Compiled> {
    if b.br.is_some() && !branch_compiled(b) {
        return None;
    }
    if s.ways.iter().flatten().any(|w| w.events.iter().any(|&(_, d)| d > i32::MAX as u64)) {
        return None;
    }
    let mut a = Asm::new(si as u32, code.events);
    a.hits = code.hits;
    let (fill, fail, checked, body, full) = (a.ops.new_dynamic_label(), a.ops.new_dynamic_label(), a.ops.new_dynamic_label(), a.ops.new_dynamic_label(), a.ops.new_dynamic_label());
    // A check of a line that fails first asks for the fill ([`fill_direct`]), with the
    // schedule's facts as it takes them; the chain goes on into the body it gives back.
    // The history's place, the run's clock base and the ways' counts as for any call into
    // Rust.
    a64!(a; =>fill);
    a.st64(CTX, offset_of!(Ctx<P>, ring), RING);
    a.set_base::<P>();
    a.st64(CTX, offset_of!(Ctx<P>, pend), COUNTS);
    a64!(a
        ; mov x0, X(CTX)
        ; mov x2, x26
    );
    a.mov64(1, si as u64 | (s.entry as u64) << 32);
    a.mov64(3, s.pc as u64 | (s.bi as u64) << 32);
    a.mov64(4, s.first as u64 | (s.last as u64) << 32);
    a64!(a; adr x5, =>body);
    a.call(fill_direct::<P> as *const () as usize);
    a64!(a; cbz x0, >out);
    // (The body's address out of x0, which the clock's reload uses.)
    a64!(a; mov x16, x0);
    a.reload_clock::<P>();
    a64!(a
        ; br x16
        ; out:
        ; br x26
    );
    // Any other check that fails leaves the chain by the stub of the way that led here
    // (x26), which is told which block it led to.
    a64!(a; =>fail);
    a.mov32(0, s.bi + 1);
    a.st32(CTX, offset_of!(Ctx<P>, link_to), 0);
    a64!(a
        ; br x26
        ; =>checked
    );
    // The checks a block's entry makes. The block's code still what the cache holds: each
    // of its lines' places holds the number wanted (written when a chain is linked).
    a.ld64(0, CTX, offset_of!(Ctx<P>, ident));
    let mut wants = Vec::new();
    for &i in lines {
        let want = a.word(false, Value::Const(0));
        wants.push(want);
        a.ld32(1, 0, 4 * i);
        a64!(a
            ; ldr w2, =>want
            ; cmp w1, w2
            ; b.ne =>fill
        );
    }
    // Its last issue before the deadline (whose steps are within the quiet run's:
    // [`chain_deadline`]).
    a.add_imm(0, CLOCK, s.last as u64);
    a.ld64(1, CTX, offset_of!(Ctx<P>, deadline));
    a64!(a
        ; cmp x0, x1
        ; b.hs =>fail
    );
    let mut waits = None;
    if let Some(d) = due {
        // A target due while a fill is going in waits for it: by the chain for that wait if
        // there is one ([`link_wait`]), else Rust's. Else the fetch starts afresh there.
        a.add_imm(0, CLOCK, d as u64);
        a.ld64(1, CTX, offset_of!(Ctx<P>, core));
        a.ld64(2, 1, offset_of!(FastCore, ifill_end));
        a64!(a
            ; add x2, x2, 3
            ; cmp x0, x2
            ; b.lo >waiting
            ; sub x0, x0, 1
        );
        if late != 0 {
            a.add_imm(0, 0, late as u64);
        }
        a.st64(1, offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 0), 0);
        a.mov32(3, b.pc & !3);
        a.st32(1, offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 1), 3);
        a64!(a; b >fetched);
        // The target is due before the fill is over (x2: three cycles after its end):
        // after the wait it is due the cycle after that, so many cycles from the clock.
        // Each wait met has its own state for the block to be entered in, and so its own
        // code: the slots (in the pool, in pairs).
        a64!(a
            ; waiting:
            ; add x0, x2, 1
            ; sub x0, x0, X(CLOCK)
        );
        for k in 0..WAIT_SLOTS {
            let (due_at, to) = (a.word(true, Value::Const(u64::MAX)), a.word(true, Value::Here(fail)));
            if k == 0 {
                waits = Some(due_at);
            }
            a64!(a
                ; ldr x1, =>due_at
                ; cmp x0, x1
                ; b.ne >other
                ; ldr x16, =>to
                ; br x16
                ; other:
            );
        }
        a64!(a
            ; b =>fail
            ; fetched:
        );
    }
    // Room in the fetch history for its records: else its last eight go back to its start.
    a.ld64(1, CTX, offset_of!(Ctx<P>, hist_limit));
    a64!(a
        ; cmp X(RING), x1
        ; b.hs =>full
        ; =>body
    );
    for i in 0..b.ops.len() {
        if b.br == Some(i) {
            branch::<P>(&mut a, b, s, i, ahead, helper);
            break;
        }
        op::<P>(&mut a, b, s, i, helper);
    }
    if b.br.is_none() {
        // Falls through: the way the schedule has for it.
        let last = b.ops.len() - 1;
        let w = s.ways[0].as_ref()?;
        let lo = runs_inline(b, last).then(|| s.off[last]);
        let len = b.ops.len() as u32;
        exit::<P>(&mut a, w, lo, Next::At(b.pc.wrapping_add(2 * len)), false, len, len);
    }
    // The fetch history's last eight records moved back to its start (where the counts in
    // registers are counted out too: that bounds them).
    a64!(a; =>full);
    a.flush_hits::<P>();
    a.ld64(7, CTX, offset_of!(Ctx<P>, hist_base));
    a64!(a; sub x6, XSP(RING), 64);
    for k in 0..8 {
        a.ld64(0, 6, 8 * k);
        a.st64(7, 8 * k, 0);
    }
    a64!(a
        ; add XSP(RING), x7, 64
        ; b =>body
    );
    // The stubs.
    let first = sites.len() as u32;
    let outs = std::mem::take(&mut a.outs);
    for (k, w) in outs.iter().enumerate() {
        leave::<P>(&mut a, w, first + k as u32);
    }
    let base = code.next();
    let (bytes, place) = a.finish_at(base);
    if !code.room(bytes.len()) {
        return None;
    }
    let at = code.put(&bytes)?;
    let at = code.addr(at);
    debug_assert_eq!(at, base);
    map_out(at, &[(0, "block".to_string())], bytes.len(), &bytes);
    for w in &outs {
        sites.push(LinkSite { cyc: w.cyc, last: w.last, carry: w.carry, jmp: place(w.jmp), slots: w.slots.iter().map(|&(p, t)| (place(p), place(t))).collect(), used: 0, to: Vec::new(), stub: place(w.stub), tramp: None, hashed: false });
    }
    // SAFETY: the way in is of the `BlockFn` type.
    let entry = unsafe { std::mem::transmute::<usize, BlockFn>(code.addr(code.enter)) };
    Some(Compiled { entry, body: place(body), checked: place(checked), wants: wants.first().map_or(0, |&w| place(w)), checks: lines.len() as u8, fail: place(fail), waits: waits.map_or(0, place) })
}
