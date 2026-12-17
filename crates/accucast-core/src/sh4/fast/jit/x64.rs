//! Generated x86-64 code for blocks. Each block is
//! generated once per schedule it runs from ([`super::super::Sched`]): the issue cycles, the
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

use super::super::super::bsc::Bsc;
use super::super::super::cache::{Line, Stats};
use super::*;
use std::ffi::c_void;
use std::mem::offset_of;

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

/// Executable memory for generated code. It starts with the one epilogue every function
/// and thunk leaves by (they all have the same frame).
pub(crate) struct Code {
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
    /// a counter that runs reads them ([`super::super::super::timing::Pipeline::counting`]), and
    /// the code is all given up when that changes ([`super::super::FastCore::drop_code`]).
    pub events: bool,
    /// The operand cache's mode the hit paths are generated for ([`Hits`]): given up
    /// with it in the same way.
    pub hits: Hits,
}

/// The code's memory: read, write and execute, taken up by the host as it is written.
#[cfg(unix)]
mod host {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
        #[cfg(target_os = "linux")]
        fn madvise(addr: *mut c_void, len: usize, advice: i32) -> i32;
    }

    pub fn map(size: usize) -> Option<*mut c_void> {
        // PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS.
        let p = unsafe { mmap(std::ptr::null_mut(), size, 7, 0x22, -1, 0) };
        if p as isize == -1 {
            return None;
        }
        // MADV_HUGEPAGE: fewer pages for the host to map the code by (2% of the core's
        // time here). Refused: no matter.
        #[cfg(target_os = "linux")]
        unsafe {
            madvise(p, size, 14)
        };
        Some(p)
    }

    /// SAFETY: `p` from [`map`] with this size, and nothing in it runs again.
    pub unsafe fn unmap(p: *mut c_void, size: usize) {
        unsafe { munmap(p, size) };
    }
}

#[cfg(windows)]
mod host {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualAlloc(addr: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        fn VirtualFree(addr: *mut c_void, size: usize, kind: u32) -> i32;
    }

    pub fn map(size: usize) -> Option<*mut c_void> {
        // MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE: counted against the commit
        // limit, but a page takes memory only once written.
        let p = unsafe { VirtualAlloc(std::ptr::null_mut(), size, 0x3000, 0x40) };
        (!p.is_null()).then_some(p)
    }

    /// SAFETY: `p` from [`map`], and nothing in it runs again.
    pub unsafe fn unmap(p: *mut c_void, _size: usize) {
        // MEM_RELEASE (the whole reservation; the size must be 0).
        unsafe { VirtualFree(p, 0, 0x8000) };
    }
}

impl Drop for Code {
    fn drop(&mut self) {
        // SAFETY: the mapping is this one's own, and no function in it can run once the
        // core that owns it is gone.
        unsafe { host::unmap(self.base as *mut c_void, self.size) };
    }
}

impl Code {
    pub fn new<P: PhysMem>() -> Option<Self> {
        // Address space, taken up as it is written (a long run of a big game fills
        // 64 MB in a couple of minutes).
        const SIZE: usize = 512 << 20;
        let p = host::map(SIZE)?;
        let mut c = Code { base: p as *mut u8, size: SIZE, used: 0, epi: 0, enter: 0, waits: (0, 0), leaves: (0, 0), mem: 0, fill: 0, ind: 0, events: true, hits: Hits::default() };
        // The way out of all generated code: what it counted in registers to where it is
        // kept ([`Asm::flush_hits`]), then add rsp, 8; pop rbp; pop r15; pop r14; pop r13;
        // pop r12; pop rbx; ret
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
        a.flush_hits::<P>();
        a.b(&[0x48, 0x83, 0xC4, 0x08, 0x5D, 0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, 0x5B, 0xC3]);
        c.epi = c.put(&a.0)?;
        // The way in: push rbx; push r12; push r13; push r14; push r15; push rbp; sub rsp, 8;
        // mov rbx, rdi; mov r12, rsi; xor r15d, r15d; xor ebp, ebp; the history's place and
        // the clock; jmp rdx (the body)
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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
        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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
pub(crate) struct Compiled {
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
pub(crate) struct LinkSite {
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
use super::super::super::decode::Sys;
use super::super::super::sr;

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
/// Field 6: the operand cache's mode the hit paths are for ([`Code::hits`]).
struct Asm(Vec<u8>, i32, u32, (usize, usize, usize), usize, bool, Hits);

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
const CC_S: u8 = 0x8;
const CC_NS: u8 = 0x9;
const CC_GE: u8 = 0xD;
const CC_G: u8 = 0xF;

/// SR.T = edx (0 or 1).
fn set_t(a: &mut Asm) {
    a.load(ECX, sr_off());
    a.alu_r(false, 4, ECX, !1);
    a.rr(0x09, ECX, EDX);
    a.store(sr_off(), ECX);
    a.4 = a.0.len();
}

/// Whether `op`, at `pc` in FPSCR mode `mode`, runs inline (and then emit it, if `a`).
/// Blocks run only in privileged mode, and generated code only with SR.FD clear
/// ([`FastCore::run_compiled`]), so neither the privileged registers nor the FPU's
/// registers need a check.
fn inline(op: Op, pc: u32, mode: u32, a: Option<&mut Asm>) -> bool {
    use super::super::super::{Alu, ImmOp, Un};
    let mut scratch = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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

/// The line of the address in eax among those the inline hit path looks in
/// ([`Ctx::oc_hit`]), in rdx, and whether it holds the address: flags of a compare with
/// the line's key ([`Line::key`]: a valid line's tag) of the address from bit 10 up,
/// which is the tag alone only for an address where the path is for ([`Hits::area`]: in
/// P1, or with [`Hits::p0`] in the first 512 MB of P0 too). Uses ecx (and edi with
/// [`Hits::oix`]).
fn hit_line<P: PhysMem>(a: &mut Asm, size: u32) {
    const { assert!(std::mem::size_of::<Line>() == 64) };
    let hits = a.6;
    if hits.oix {
        // The line ((a >> 25) & 1) * 256 + ((a >> 5) & 0xFF), times 32: mov ecx, eax;
        // mov edi, eax; and ecx, 0x1FE0; shr edi, 12; and edi, 0x2000; or ecx, edi
        a.b(&[0x89, 0xC1, 0x89, 0xC7, 0x81, 0xE1, 0xE0, 0x1F, 0, 0, 0xC1, 0xEF, 0x0C, 0x81, 0xE7, 0x00, 0x20, 0, 0, 0x09, 0xF9]);
    } else {
        // mov ecx, eax; and ecx, 0x3FE0 (the line a >> 5 & 0x1FF, times 32)
        a.b(&[0x89, 0xC1, 0x81, 0xE1, 0xE0, 0x3F, 0, 0]);
    }
    a.ld(true, RDX, R12, offset_of!(Ctx<P>, oc_hit) as i32);
    // lea rdx, [rdx + rcx*2]
    a.b(&[0x48, 0x8D, 0x14, 0x4A]);
    // The address from bit 10 up, with the bits that an access of `size` bytes must have
    // clear rotated above them (no key has any there, so an address not aligned hits
    // nothing).
    let k = size.trailing_zeros() as u8;
    if hits.p0 {
        // Without bit 31, so that P0's first 512 MB and P1 are the same:
        // lea ecx, [rax + rax]; ror ecx, k + 1; shr ecx, 10 - k (the bits from 21 up are
        // then the low bit shifted in, a zero, and the address's low k).
        a.b(&[0x8D, 0x0C, 0x00]);
        if k != 0 {
            a.b(&[0xC1, 0xC9, k + 1]);
        }
        a.b(&[0xC1, 0xE9, if k != 0 { 10 - k } else { 11 }]);
    } else {
        // With bit 31 the other way up, so that P1's three bits are clear and P0's are
        // not: lea ecx, [rax - 0x80000000]; ror ecx, k; shr ecx, 10 - k
        a.b(&[0x8D, 0x88, 0, 0, 0, 0x80]);
        if k != 0 {
            a.b(&[0xC1, 0xC9, k]);
        }
        a.b(&[0xC1, 0xE9, 10 - k]);
    }
    // cmp ecx, [rdx + key]
    a.ins(false, &[0x3B], ECX, Rm::M(RDX, offset_of!(Line, key) as i32), &[]);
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

/// A call of [`pure_direct`] for the instruction `w`.
fn pure_call<P: PhysMem>(a: &mut Asm, w: u16) {
    // mov rdi, r12; mov esi, w; mov rax, pure_direct; call rax
    a.b(&[0x4C, 0x89, 0xE7, 0xBE]);
    a.d32(w as u32);
    a.b(&[0x48, 0xB8]);
    a.b(&(pure_direct::<P> as *const () as u64).to_le_bytes());
    a.b(&[0xFF, 0xD0]);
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
    // (An instruction timed as making no access, [`super::super::Block::p4`], is the helper's too:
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
    // An address where the path is for ([`Hits::area`]: P1, and P0 by the mode) whose line
    // (((a >> 13) & 1) * 256 + ((a >> 5) & 0xFF), which is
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
    // (A store with a fill not settled waits for all of it, whatever its line
    // ([`Bsc::hit`]): that is the shared piece's, further down.)
    if !f.store {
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
    }
    // A fill not settled, a miss, or an address the path above is not for: by the shared
    // piece ([`Code::mem`], `mem_other`), which moves the data too and writes the history's
    // record; what is left here is what it is told (each of these pieces was 550 bytes
    // more when it did that itself, and they run often enough to crowd the host's
    // instruction cache). mov esi, the place and the size; mov ecx, si; mov r8d, the
    // issue's offset and the last issue's; mov r9d, where the data and the base are
    marks.push((c.0.len(), "cold mem other".to_string()));
    into.push((other, c.0.len()));
    if f.store {
        into.push((unsettled, c.0.len()));
    }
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

/// PREF: nothing to do for a line already in the cache (the usual case in a loop
/// that prefetches ahead); a store queue's flush and a miss in RAM by [`pref_slow`]; the
/// helper's otherwise.
/// (The block's last instruction, as a memory access there: with a way out of its own
/// beside the path for when [`pref_slow`] has done it, `tail`.)
#[allow(clippy::too_many_arguments)]
fn pref_op<P: PhysMem>(a: &mut Asm, cold: &mut Cold, n: u8, i: usize, last: bool, s: &Sched, helper: usize, exits: &mut Vec<usize>, tail: Option<&Tail>, links: &mut Vec<LocalLink>) {
    if (s.xmask | s.noacc) >> i & 1 != 0 {
        a.call_helper::<P>(i, helper, exits);
        return;
    }
    a.flush_hist();
    let mut slow = Vec::new();
    a.load(EAX, reg(n));
    // An address whose line holds it, the cache in the mode handled (as in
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
    c.d32(site(i, s, last, false) | if tail.is_some() { TAIL } else { 0 });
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
    match tail {
        // The block's last instruction, done: its way out from here ([`Tail`]).
        Some(t) => {
            if t.taken {
                c.mov_mi8(R12, run_off::<P>(offset_of!(Run, taken)), 0);
            }
            exit::<P>(c, t.w, None, t.next, t.fetch, t.k, t.steps, links);
            links.last_mut().expect("the way out").cold = true;
        }
        None => {
            if !last {
                c.alu_m(true, 7, R12, offset_of!(Ctx<P>, bail) as i32, 0);
                let on = c.jcc(CC_E);
                c.st(true, R12, offset_of!(Ctx<P>, ring) as i32, R13);
                c.mov_imm(EAX, INTERPRET);
                cexits.push(c.jmp());
                c.patch(on);
            }
            back.push((c.jmp(), cont));
        }
    }
    c.patch(declined);
    c.call_helper::<P>(i, helper, cexits);
    back.push((c.jmp(), cont));
    let _ = exits;
}

/// The FPU's arithmetic with a fast path ([`Cpu::fast_fpu`], which declines having
/// changed nothing): called straight from generated code, the helper only if it declines.
/// The usual single-precision cases of FMUL, FDIV, FADD, FSUB, FMAC, FCMP/EQ, FCMP/GT,
/// FLOAT and FTRC, as
/// [`Cpu::fast_fpu`] does them (no exception enabled, operands and
/// result normal; a compare's and FTRC's may be zero too): the result, T, and FPSCR's cause and flag
/// (inexact alone can be raised). Rounding to nearest, or toward zero (FPSCR.RM = 1, which
/// the block's mode has): the result rounded to nearest, then the single before it if
/// that is past the exact result, by the sign of what tells whether it is inexact (as
/// `Cpu::soft_fpu`). FSQRT of a positive normal too. Jumps in `slow` leave with nothing
/// changed; so do those in `odd`, for [`fpu_odd`]'s pieces beside the path: 0 where an
/// operand of FADD, FSUB, FMUL or FDIV, or one of FMAC's product, is not a normal (a zero,
/// most often), 1 where a sum of two normals is not one (zero: they cancel). False, with
/// nothing emitted, for what it does not do.
fn fpu_fast(a: &mut Asm, fop: FOp, n: u8, m: u8, mode: u32, slow: &mut Vec<usize>, odd: &mut [Vec<usize>; 2]) -> bool {
    // (A block's mode has its rounding mode and exception enables: [`super::super::KEY`].)
    if mode & (fpscr::PR | fpscr::ENABLES) != 0 || !matches!(fop, FOp::Fmul | FOp::Fdiv | FOp::Fadd | FOp::Fsub | FOp::Fmac | FOp::FcmpEq | FOp::FcmpGt | FOp::Float | FOp::Ftrc | FOp::Fsqrt) {
        return false;
    }
    let rz = mode & fpscr::RM != 0;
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
    // The largest single is `host_arith`'s to decline: lea esi, [rdx + rdx];
    // cmp esi, 0xFEFFFFFE.
    let largest = |a: &mut Asm, slow: &mut Vec<usize>| {
        a.b(&[0x8D, 0x34, 0x12, 0x81, 0xFE]);
        a.d32(0xFEFF_FFFE);
        slow.push(a.jcc(CC_E));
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
    // The result's end: its bits in edx, rounded to nearest; the host's flags say whether
    // it is inexact (not equal). Rounding to nearest, `checked` already: stored, and the
    // status. Toward zero, `d` is the register with the exact result less the result (or
    // anything with that one's sign bit) and `sign` says what its sign bit is to be
    // compared with: the result's own (edx), or with `sign` what eax's is (a quotient's
    // remainder against the dividend). The result steps to the single before it (its
    // bits less one) where the two signs differ and it is inexact; then it must be a
    // normal still, and not the largest: an infinity stepped down is that, the smallest
    // normal a denormal, and a zero nothing.
    let finish = |a: &mut Asm, at: usize, d: u8, eax_sign: bool, check: bool, slow: &mut Vec<usize>, not_normal: &mut Vec<usize>| {
        if !rz {
            a.store(at, EDX);
            a.setcc_edx(CC_NE);
            status(a);
            return;
        }
        // setne dil; movzx edi, dil; movq rsi, xmm(d); shr rsi, 63
        a.b(&[0x40, 0x0F, 0x95, 0xC7, 0x40, 0x0F, 0xB6, 0xFF, 0x66, 0x48, 0x0F, 0x7E, 0xC6 | d << 3, 0x48, 0xC1, 0xEE, 0x3F]);
        if !eax_sign {
            a.b(&[0x89, 0xD0]); // mov eax, edx
        }
        // shr eax, 31; xor esi, eax; and esi, edi; sub edx, esi
        a.b(&[0xC1, 0xE8, 0x1F, 0x31, 0xC6, 0x21, 0xFE, 0x29, 0xF2]);
        if check {
            plain(a, EDX, false, not_normal);
            largest(a, slow);
        }
        a.store(at, EDX);
        a.b(&[0x89, 0xFA]); // mov edx, edi
        status(a);
    };
    match fop {
        FOp::Fmul | FOp::Fdiv | FOp::Fadd | FOp::Fsub => {
            a.load(EAX, fpr(mode, n));
            a.load(ECX, fpr(mode, m));
            plain(a, EAX, false, &mut odd[0]);
            plain(a, ECX, false, &mut odd[0]);
            if fop == FOp::Fsub {
                a.b(&[0x81, 0xF1, 0, 0, 0, 0x80]); // xor ecx, 0x80000000: a - b = a + -b
            }
            // (A sum that is not a normal may be the zero of two that cancel: `odd`.)
            let sum = matches!(fop, FOp::Fadd | FOp::Fsub);
            // xmm0 = a, xmm1 = b; xmm2, xmm3 the same as doubles.
            a.b(&[0x66, 0x0F, 0x6E, 0xC0, 0x66, 0x0F, 0x6E, 0xC9, 0xF3, 0x0F, 0x5A, 0xD0, 0xF3, 0x0F, 0x5A, 0xD9]);
            // xmm0 = the result, its bits in edx: normal, or the slow path's.
            let arith = match fop {
                FOp::Fmul => 0x59,
                FOp::Fdiv => 0x5E,
                _ => 0x58,
            };
            a.b(&[0xF3, 0x0F, arith, 0xC1, 0x66, 0x0F, 0x7E, 0xC2]);
            if !rz {
                if sum {
                    plain(a, EDX, false, &mut odd[1]);
                } else {
                    plain(a, EDX, false, slow);
                }
                if fop == FOp::Fdiv {
                    largest(a, slow);
                }
            }
            a.b(&[0xF3, 0x0F, 0x5A, 0xC8]); // cvtss2sd xmm1, xmm0: the result as a double
            let d = if fop == FOp::Fmul {
                // Inexact: the product, exact in a double, is not the result.
                a.b(&[0xF2, 0x0F, 0x59, 0xD3]); // mulsd xmm2, xmm3
                if rz {
                    // Less the result: subsd xmm2, xmm1; xorpd xmm5, xmm5; ucomisd xmm2, xmm5
                    a.b(&[0xF2, 0x0F, 0x5C, 0xD1, 0x66, 0x0F, 0x57, 0xED, 0x66, 0x0F, 0x2E, 0xD5]);
                } else {
                    a.b(&[0x66, 0x0F, 0x2E, 0xD1]); // ucomisd xmm2, xmm1
                }
                2
            } else if fop == FOp::Fdiv {
                // Inexact: the quotient times the divisor, exact in a double, is not the
                // dividend (the host's divide raises its inexact flag for the same).
                a.b(&[0xF2, 0x0F, 0x59, 0xCB]); // mulsd xmm1, xmm3
                if rz {
                    // The dividend less that (the exact quotient less the result has its
                    // sign times the divisor's, and the result the dividend's times the
                    // divisor's): subsd xmm2, xmm1; xorpd xmm5, xmm5; ucomisd xmm2, xmm5
                    a.b(&[0xF2, 0x0F, 0x5C, 0xD1, 0x66, 0x0F, 0x57, 0xED, 0x66, 0x0F, 0x2E, 0xD5]);
                } else {
                    a.b(&[0x66, 0x0F, 0x2E, 0xCA]); // ucomisd xmm1, xmm2
                }
                2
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
                4
            };
            if sum {
                let mut not_normal = std::mem::take(&mut odd[1]);
                finish(a, fpr(mode, n), d, false, true, slow, &mut not_normal);
                odd[1] = not_normal;
            } else {
                let mut not_normal = Vec::new();
                finish(a, fpr(mode, n), d, fop == FOp::Fdiv, true, slow, &mut not_normal);
                slow.extend(not_normal);
            }
        }
        FOp::Fmac => {
            // FR0 * FRm + FRn, fused; all three normal, and the result.
            a.load(EAX, fpr(mode, 0));
            a.load(ECX, fpr(mode, m));
            a.load(EDX, fpr(mode, n));
            plain(a, EAX, false, &mut odd[0]);
            plain(a, ECX, false, &mut odd[0]);
            plain(a, EDX, false, slow);
            // movd xmm1, eax; movd xmm2, ecx; movd xmm0, edx
            a.b(&[0x66, 0x0F, 0x6E, 0xC8, 0x66, 0x0F, 0x6E, 0xD1, 0x66, 0x0F, 0x6E, 0xC2]);
            // xmm3 = the product, exact in a double; xmm4 = the addend as one
            a.b(&[0xF3, 0x0F, 0x5A, 0xD9, 0xF3, 0x0F, 0x5A, 0xE2, 0xF2, 0x0F, 0x59, 0xDC, 0xF3, 0x0F, 0x5A, 0xE0]);
            // vfmadd231ss xmm0, xmm1, xmm2; movd edx, xmm0
            a.b(&[0xC4, 0xE2, 0x71, 0xB9, 0xC2, 0x66, 0x0F, 0x7E, 0xC2]);
            if !rz {
                plain(a, EDX, false, slow);
            }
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
            // (`soft_fpu` takes the largest single here; so does this, toward zero too:
            // `largest` then turns down only what it need not.)
            let mut not_normal = Vec::new();
            finish(a, fpr(mode, n), 5, false, true, slow, &mut not_normal);
            slow.extend(not_normal);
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
        FOp::Fsqrt => {
            // The root of a positive normal (always a normal): inexact when its square,
            // exact in a double, is not the operand; toward zero, the single before it
            // when the square is the larger.
            a.load(EAX, fpr(mode, n));
            plain(a, EAX, false, slow);
            a.b(&[0x85, 0xC0]); // test eax, eax
            slow.push(a.jcc(CC_S));
            // movd xmm0, eax; cvtss2sd xmm2, xmm0; sqrtss xmm0, xmm0; movd edx, xmm0;
            // cvtss2sd xmm1, xmm0; mulsd xmm1, xmm1
            a.b(&[0x66, 0x0F, 0x6E, 0xC0, 0xF3, 0x0F, 0x5A, 0xD0, 0xF3, 0x0F, 0x51, 0xC0, 0x66, 0x0F, 0x7E, 0xC2, 0xF3, 0x0F, 0x5A, 0xC8, 0xF2, 0x0F, 0x59, 0xC9]);
            if rz {
                // The operand less the square: subsd xmm2, xmm1; xorpd xmm5, xmm5;
                // ucomisd xmm2, xmm5
                a.b(&[0xF2, 0x0F, 0x5C, 0xD1, 0x66, 0x0F, 0x57, 0xED, 0x66, 0x0F, 0x2E, 0xD5]);
            } else {
                a.b(&[0x66, 0x0F, 0x2E, 0xCA]); // ucomisd xmm1, xmm2
            }
            finish(a, fpr(mode, n), 2, false, false, slow, &mut Vec::new());
        }
        FOp::Ftrc => {
            // FRm cut to an integer in FPUL, whatever the rounding mode: a normal or a
            // zero in range (the host answers 0x80000000 out of it, which is left to
            // `fast_fpu` with -2^31 itself). No exception: the cause is cleared.
            a.load(EAX, fpr(mode, m));
            plain(a, EAX, true, slow);
            // movd xmm0, eax; cvttss2si edx, xmm0; cmp edx, 0x80000000
            a.b(&[0x66, 0x0F, 0x6E, 0xC0, 0xF3, 0x0F, 0x2C, 0xD0, 0x81, 0xFA, 0, 0, 0, 0x80]);
            slow.push(a.jcc(CC_E));
            a.store(offset_of!(Cpu, fpul), EDX);
            a.alu_m(false, 4, RBX, fpscr_at as i32, !(0x3F << 12));
        }
        _ => {
            // FLOAT: FPUL as a single; inexact when the single is not the integer.
            a.load(EAX, offset_of!(Cpu, fpul));
            // pxor xmm0, xmm0; pxor xmm1, xmm1; cvtsi2ss xmm0, eax; cvtsi2sd xmm1, eax
            a.b(&[0x66, 0x0F, 0xEF, 0xC0, 0x66, 0x0F, 0xEF, 0xC9, 0xF3, 0x0F, 0x2A, 0xC0, 0xF2, 0x0F, 0x2A, 0xC8]);
            // cvtss2sd xmm2, xmm0; movd edx, xmm0
            a.b(&[0xF3, 0x0F, 0x5A, 0xD0, 0x66, 0x0F, 0x7E, 0xC2]);
            if rz {
                // The integer less the single: subsd xmm1, xmm2; xorpd xmm5, xmm5;
                // ucomisd xmm1, xmm5. (A single stepped back from an integer's is still
                // a normal, and never the largest.)
                a.b(&[0xF2, 0x0F, 0x5C, 0xCA, 0x66, 0x0F, 0x57, 0xED, 0x66, 0x0F, 0x2E, 0xCD]);
            } else {
                a.b(&[0x66, 0x0F, 0x2E, 0xD1]); // ucomisd xmm2, xmm1
            }
            finish(a, fpr(mode, n), 1, false, false, slow, &mut Vec::new());
        }
    }
    true
}

/// The pieces beside [`fpu_fast`]'s path for `odd`'s cases, in the function's cold part
/// `c`: where each starts (`None`: the instruction has none), with their jumps back to
/// after the instruction in `back` and those that leave with nothing changed, for the
/// call behind the path, in `slow` (all places in `c`).
///
/// 0, an operand that is not a normal: with every operand a normal or a zero the result
/// is exact and is what the host makes of it under any rounding (a sum with a zero is the
/// other operand, a product with one a zero, a zero over a normal a zero, FMAC's product
/// a zero and its sum the addend; zeros' signs as IEEE has them, which is what
/// `Cpu::soft_fpu` and `Cpu::host_arith` give), so it is stored and FPSCR's cause cleared.
/// 1, a sum of two normals that is not one: stored the same way if it is a zero (the two
/// cancel, exactly).
fn fpu_odd(c: &mut Asm, fop: FOp, n: u8, m: u8, mode: u32, back: &mut Vec<usize>, slow: &mut Vec<usize>) -> [Option<usize>; 2] {
    let fpscr_at = offset_of!(Cpu, fpscr) as u32;
    // As `fpu_fast`'s: register `r`'s single a normal, or with `zero` a zero.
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
    // The result in edx stored, the cause cleared (nothing raised), and back.
    let done = |a: &mut Asm, back: &mut Vec<usize>| {
        a.store(fpr(mode, n), EDX);
        a.alu_m(false, 4, RBX, fpscr_at as i32, !(0x3F << 12));
        back.push(a.jmp());
    };
    match fop {
        FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv => {
            let operand = c.0.len();
            c.load(EAX, fpr(mode, n));
            c.load(ECX, fpr(mode, m));
            plain(c, EAX, true, slow);
            // (A divisor that is a zero is the full path's: a division by zero.)
            plain(c, ECX, fop != FOp::Fdiv, slow);
            if fop == FOp::Fsub {
                c.b(&[0x81, 0xF1, 0, 0, 0, 0x80]); // xor ecx, 0x80000000
            }
            let arith = match fop {
                FOp::Fmul => 0x59,
                FOp::Fdiv => 0x5E,
                _ => 0x58,
            };
            // movd xmm0, eax; movd xmm1, ecx; the operation; movd edx, xmm0
            c.b(&[0x66, 0x0F, 0x6E, 0xC0, 0x66, 0x0F, 0x6E, 0xC9, 0xF3, 0x0F, arith, 0xC1, 0x66, 0x0F, 0x7E, 0xC2]);
            done(c, back);
            let result = matches!(fop, FOp::Fadd | FOp::Fsub).then(|| {
                let at = c.0.len();
                // The sum's bits are in edx: a zero of either sign? lea esi, [rdx + rdx];
                // test esi, esi
                c.b(&[0x8D, 0x34, 0x12, 0x85, 0xF6]);
                slow.push(c.jcc(CC_NE));
                done(c, back);
                at
            });
            [Some(operand), result]
        }
        FOp::Fmac => {
            let operand = c.0.len();
            c.load(EAX, fpr(mode, 0));
            c.load(ECX, fpr(mode, m));
            c.load(EDX, fpr(mode, n));
            plain(c, EAX, true, slow);
            plain(c, ECX, true, slow);
            plain(c, EDX, true, slow);
            // movd xmm1, eax; movd xmm2, ecx; movd xmm0, edx; vfmadd231ss xmm0, xmm1, xmm2;
            // movd edx, xmm0
            c.b(&[0x66, 0x0F, 0x6E, 0xC8, 0x66, 0x0F, 0x6E, 0xD1, 0x66, 0x0F, 0x6E, 0xC2, 0xC4, 0xE2, 0x71, 0xB9, 0xC2, 0x66, 0x0F, 0x7E, 0xC2]);
            done(c, back);
            [Some(operand), None]
        }
        _ => [None, None],
    }
}

/// An FPU instruction [`Cpu::fast_fpu`] takes: inline where [`fpu_fast`] does it, else by
/// a call to it, and the helper's if that declines.
fn fpu_op<P: PhysMem>(a: &mut Asm, cold: &mut Cold, w: u16, mode: u32, i: usize, s: &Sched, helper: usize, exits: &mut Vec<usize>) {
    a.flush_hist();
    let mut slow = Vec::new();
    let mut odd = [Vec::new(), Vec::new()];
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
        None => matches!(decode_cached(w), Op::Fpu { op, n, m } if fpu_fast(a, op, n, m, mode, &mut slow, &mut odd)),
    };
    // (Where the instruction's inline path ends: its pieces beside the path come back here.)
    let end = a.here();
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
        // The inline path's odd cases ([`fpu_odd`]), then the call for all else.
        let mut odd_slow = Vec::new();
        if odd.iter().any(|o| !o.is_empty())
            && let Op::Fpu { op, n, m } = decode_cached(w)
        {
            marks.push((c.0.len(), "cold fpu odd".to_string()));
            let mut odd_back = Vec::new();
            let pieces = fpu_odd(c, op, n, m, mode, &mut odd_back, &mut odd_slow);
            back.extend(odd_back.into_iter().map(|j| (j, end)));
            for (jumps, piece) in odd.iter_mut().zip(pieces) {
                match piece {
                    Some(at) => into.extend(jumps.drain(..).map(|j| (j, at))),
                    None => slow.append(jumps),
                }
            }
        }
        let at = c.0.len();
        marks.push((at, "cold fpu".to_string()));
        into.extend(slow.into_iter().map(|j| (j, at)));
        for j in odd_slow {
            c.0[j..j + 4].copy_from_slice(&((at as i64 - (j as i64 + 4)) as i32).to_le_bytes());
        }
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
        (None, Op::Pref { n }) => pref_op::<P>(a, cold, n, j, true, s, helper, exits, Some(tail), links),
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
pub(crate) fn worth(b: &Block) -> bool {
    (0..b.ops.len()).any(|i| runs_inline(b, i))
}

/// Generate `b`'s function for schedule `s`, its helper `helper`; its ways out that can be
/// chained are added to `sites` (their index is the link's id).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile<P: PhysMem>(code: &mut Code, b: &Block, s: &Sched, si: usize, lines: &[usize], due: Option<u8>, late: u8, ahead: Option<(usize, u32)>, helper: usize, sites: &mut Vec<LinkSite>) -> Option<Compiled> {
    if b.br.is_some() && !branch_compiled(b) {
        return None;
    }
    if s.ways.iter().flatten().any(|w| w.events.iter().any(|&(_, d)| d > i32::MAX as u64)) {
        return None;
    }
    let mut a = Asm(Vec::new(), 0, si as u32, (code.waits.0, code.waits.1, code.mem), NO_T, code.events, code.hits);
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
    let mut cold = Cold { a: Asm(Vec::new(), 0, si as u32, (code.waits.0, code.waits.1, code.mem), NO_T, code.events, code.hits), marks: Vec::new(), into: Vec::new(), back: Vec::new(), exits: Vec::new(), to: Vec::new() };
    // The way in from another block's way out (the way has moved the clock to this block's
    // base): the checks a block's entry makes. The block's code still what the cache
    // holds: each of its lines' places holds the number wanted ([`super::super::Checks`]; the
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
        // A cycle before it is due ([`Pipeline`]'s `fetch`), later after a branch that
        // issued beside an instruction that waited (`TARGET_LATE`).
        a.alu_r(true, 5, RAX, 1);
        if late != 0 {
            a.alu_r(true, 0, RAX, late as i32);
        }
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
            let last = b.br.is_none() && i + 1 == b.ops.len();
            pref_op::<P>(&mut a, &mut cold, n, i, last, s, helper, &mut exits, tail.as_ref().filter(|_| last), &mut links);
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
pub(crate) fn link_wait<P: PhysMem>(code: &mut Code, f: &Compiled, later: u8, late_by: u8, wait: u8, to: &Compiled, last: u32, pc: u32) -> bool {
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
    let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
    // Its last issue before the deadline, and room in the fetch history (else Rust's).
    a.lea(RAX, R14, last as i32);
    a.ins(true, &[0x3B], RAX, Rm::M(R12, offset_of!(Ctx<P>, deadline) as i32), &[]);
    let late = a.jcc(CC_AE);
    a.ins(true, &[0x3B], R13, Rm::M(R12, offset_of!(Ctx<P>, hist_limit) as i32), &[]);
    let full = a.jcc(CC_AE);
    a.lea(RAX, R14, later as i32 - 1 + late_by as i32);
    a.ld(true, RCX, R12, offset_of!(Ctx<P>, core) as i32);
    a.st(true, RCX, (offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 0)) as i32, RAX);
    a.mov_mi(false, RCX, (offset_of!(FastCore, fetch_from) + offset_of!((u64, u32), 1)) as i32, (pc & !3) as i32);
    a.alu_m(true, 0, RCX, (offset_of!(FastCore, stats) + offset_of!(FastStats, waits)) as i32, 1);
    a.ld(true, RDX, R12, offset_of!(Ctx<P>, pipe) as i32);
    let events = |m: usize| (offset_of!(Pipeline, events) + 8 * m) as i32;
    a.alu_m(true, 0, RDX, events(super::super::super::timing::mode::HOLD_IC), wait as i32);
    a.alu_m(true, 5, RDX, events(super::super::super::timing::mode::WAIT_BRANCH), wait as i32);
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

/// The link a way's stub (as a failed check of a chain reaches it) says was taken.
#[inline(always)]
pub(crate) fn stub_id(stub: usize) -> u32 {
    // SAFETY: a stub's first instruction is `mov eax, the way's number | FAILED`.
    unsafe { ((stub + 1) as *const u32).read_unaligned() }
}

/// Undo `site`'s chains: it leads to its stub again, as when its function was generated.
pub(crate) fn unlink(code: &mut Code, site: &mut LinkSite) {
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
pub(crate) fn link(code: &mut Code, site: &mut LinkSite, t: &Target, again: bool, ind: &mut [Ind]) -> bool {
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
                        let mut a = Asm(Vec::new(), 0, 0, (0, 0, 0), NO_T, true, Hits { p0: false, oix: false });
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

