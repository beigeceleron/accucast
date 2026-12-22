//! Loads and stores ([`Mem`], the shared description of each form): the operand cache's hit
//! inline, everything else by [`mem_other`], and what that declines by the helper.
//!
//! The hit path is the x86-64 backend's: the address's line among those [`Ctx::oc_hit`] (a store's: [`Ctx::oc_store`])
//! points at (the cache's lines in the mode the path handles, else lines nothing hits),
//! the address from bit 10 up compared with the line's key ([`Line::key`]: valid and the
//! tag in one compare, and an address not aligned hits nothing), and nothing in flight on
//! the bus at the issue cycle ([`Ctx::settle_at`]). The data moves, the hit is counted in
//! `HITS` ([`STORE_HIT`] for a store, which marks the line dirty), the base register is
//! updated and the history's record is written at the issue cycle.
//!
//! In the cache's RAM mode (`CCR.ORA`) the RAM half's aligned accesses and the cache half's
//! settled load hits are inline too, as the x86-64 backend's `Code::mem` piece has them.
//!
//! Not inline here yet (each goes to [`mem_other`], which does all of them right, only
//! slower): a hit's wait while a fill is in flight, the store queues, and the block's last
//! instruction's miss (its way out has no copy beside the
//! path: [`TAIL`] is never set, so that is the helper's).

use super::super::super::super::cache::Line;
use super::*;

/// Instruction `i`, a load or store of form `f`: the hit path inline, [`mem_other`] else,
/// the helper for what that declines.
pub(super) fn mem_op<P: PhysMem>(a: &mut Asm, f: &Mem, i: usize, last: bool, s: &Sched, helper: usize) {
    // (An instruction timed as making no access is the helper's: it finds out whether
    // that holds.)
    if (s.xmask | s.noacc) >> i & 1 != 0 {
        a.call_helper::<P>(i, helper);
        return;
    }
    // Both paths start and end with every record written and RING past them.
    a.flush_hist();
    // The address, in w0.
    match f.abs {
        Some(v) => a.mov32(0, v),
        None => a.ld32(0, CPU, f.base),
    }
    if f.r0 {
        a.ld32(1, CPU, reg(0));
        a64!(a; add w0, w0, w1);
    } else if f.disp != 0 {
        a.mov32(1, f.disp);
        a64!(a; add w0, w0, w1);
    }
    if f.dec {
        a.mov32(1, f.size);
        a64!(a; sub w0, w0, w1);
    }
    // The line, in x2: ((a >> 5) & 0x1FF) lines into what `oc_hit` or `oc_store` points at (with
    // `CCR.OIX`, address bit 25 for bit 13: [`Hits::oix`]).
    const { assert!(std::mem::size_of::<Line>() == 64) };
    a.ld64(2, CTX, if f.store { offset_of!(Ctx<P>, oc_store) } else { offset_of!(Ctx<P>, oc_hit) });
    if a.hits.oix {
        a64!(a
            ; and w3, w0, 0x1FE0
            ; lsr w1, w0, 12
            ; and w1, w1, 0x2000
            ; orr w3, w3, w1
            ; add x2, x2, x3, lsl 1
        );
    } else {
        a64!(a
            ; and w3, w0, 0x3FE0
            ; add x2, x2, x3, lsl 1
        );
    }
    // The address from bit 10 up, with the bits an access of `size` bytes must have clear
    // rotated above them, against the line's key (a valid line's tag): equal only where
    // the path is for ([`Hits::area`]). With [`Hits::p0`] bit 31 is shifted out first, so
    // that P0's first 512 MB and P1 are the same; without, it is turned over, so that
    // P1's three bits are clear and P0's are not.
    let k = f.size.trailing_zeros();
    if a.hits.p0 {
        if k == 0 {
            a64!(a; ubfx w1, w0, 10, 21);
        } else {
            let (round, back) = (k + 1, 10 - k);
            a64!(a
                ; lsl w1, w0, 1
                ; ror w1, w1, round
                ; lsr w1, w1, back
            );
        }
    } else {
        let back = 10 - k;
        a64!(a; eor w1, w0, 0x80000000);
        if k != 0 {
            a64!(a; ror w1, w1, k);
        }
        a64!(a; lsr w1, w1, back);
    }
    a.ld32(4, 2, offset_of!(Line, key));
    a64!(a
        ; cmp w1, w4
        ; b.ne >other
    );
    // Nothing in flight at the issue cycle (in x5): settle <= the issue.
    a.add_imm(5, CLOCK, s.off[i] as u64);
    a.ld64(6, CTX, offset_of!(Ctx<P>, settle_at));
    a64!(a
        ; cmp x6, x5
        ; b.hi >other
    );
    move_data::<P>(a, f, Hit::Counted);
    a64!(a
        ; b >done
        ; other:
    );
    // In the cache's RAM mode (`CCR.ORA`, which a program that keeps its data there makes
    // every access one of): an aligned access to the RAM half, or a load of P1 that hits the
    // cache half with nothing in flight. Else Rust's.
    let (rust, ram) = (a.ops.new_dynamic_label(), a.ops.new_dynamic_label());
    if f.size > 1 {
        let mask = f.size - 1;
        a64!(a
            ; tst w0, mask
            ; b.ne =>rust
        );
    }
    a.ld64(6, CTX, offset_of!(Ctx<P>, ora_ok));
    a64!(a
        ; cbz x6, =>rust
        ; lsr w6, w0, 26
        ; cmp w6, 0x1F
        ; b.eq =>ram
    );
    if !f.store {
        // The cache half: in P1 (not its last 64 MB), the line valid with the tag, the
        // bus settled by the issue cycle.
        a.ld64(6, CTX, offset_of!(Ctx<P>, hit_ok));
        a64!(a
            ; cbnz x6, =>rust
            ; lsr w6, w0, 29
            ; cmp w6, 4
            ; b.ne =>rust
            ; ubfx w6, w0, 26, 3
            ; cmp w6, 7
            ; b.eq =>rust
            ; ubfx w6, w0, 5, 8
        );
        a.ld64(2, CTX, offset_of!(Ctx<P>, oc));
        a64!(a; add x2, x2, x6, lsl 6);
        a.mem(false, W::B, 6, 2, offset_of!(Line, valid));
        a64!(a
            ; cbz w6, =>rust
            ; ubfx w6, w0, 10, 19
        );
        a.ld32(7, 2, offset_of!(Line, tag));
        a64!(a
            ; cmp w6, w7
            ; b.ne =>rust
        );
        a.add_imm(5, CLOCK, s.off[i] as u64);
        a.ld64(6, CTX, offset_of!(Ctx<P>, settle));
        a64!(a
            ; ldr x6, [x6]
            ; cmp x6, x5
            ; b.hi =>rust
        );
        move_data::<P>(a, f, Hit::Counted);
        a64!(a; b >done);
    }
    // (A store, or a load the cache half declines, is Rust's.)
    a64!(a; b =>rust);
    // The RAM half: line ((a >> 5) & 0xFF) + 256, nothing counted or marked.
    a64!(a
        ; =>ram
        ; ubfx w6, w0, 5, 8
        ; orr w6, w6, 0x100
    );
    a.ld64(2, CTX, offset_of!(Ctx<P>, oc));
    a64!(a; add x2, x2, x6, lsl 6);
    a.add_imm(5, CLOCK, s.off[i] as u64);
    move_data::<P>(a, f, Hit::Ram);
    a64!(a
        ; b >done
        ; =>rust
    );
    // Anything else: by `mem_other`, with the history's place, the run's clock base and the
    // ways' counts where Rust reads them; it moves the data, updates the base and writes
    // the record. 0: done; 1: done, and the rest of the block is the interpreter's; 2:
    // nothing done, the helper's.
    assert!(s.off[i] < 1 << 16 && s.last < 1 << 16 && f.data < 1 << 14 && f.base < 1 << 14);
    a.st64(CTX, offset_of!(Ctx<P>, ring), RING);
    a.set_base::<P>();
    a.st64(CTX, offset_of!(Ctx<P>, pend), COUNTS);
    a64!(a
        ; mov w2, w0
        ; mov x0, X(CTX)
    );
    a.mov32(1, site(i, s, last, f.store) | f.size << 18);
    a.mov32(3, a.si);
    a.mov32(4, s.off[i] | s.last << 16);
    a.mov32(5, f.data as u32 | (f.base as u32) << 14 | (f.inc as u32) << 28 | (f.dec as u32) << 29);
    a.call(mem_other::<P> as *const () as usize);
    a64!(a; mov w7, w0);
    a.ld64(RING, CTX, offset_of!(Ctx<P>, ring));
    a.reload_clock::<P>();
    a64!(a
        ; cbz w7, >done
        ; cmp w7, 1
        ; b.ne >helped
    );
    a.mov32(0, INTERPRET);
    a64!(a
        ; br X(EPI)
        ; helped:
    );
    a.call_helper::<P>(i, helper);
    a64!(a; done:);
}

/// How [`move_data`] counts the access.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    /// An operand-cache hit: counted in `HITS`, and a store marks the line dirty.
    Counted,
    /// The cache's RAM half: nothing counted or marked.
    Ram,
}

/// The access's data moved, its line in x2 and its address in w0: the base register
/// updated, the hit counted as `hit` says, and the history's record written at the issue
/// cycle (x5).
fn move_data<P: PhysMem>(a: &mut Asm, f: &Mem, hit: Hit) {
    a64!(a
        ; and w3, w0, 0x1F
        ; add x3, x2, x3
    );
    a.add_imm(3, 3, offset_of!(Line, data) as u64);
    if f.store {
        if f.size == 8 {
            a.ld64(1, CPU, f.data);
        } else {
            a.ld32(1, CPU, f.data);
        }
        match f.size {
            1 => a64!(a; strb w1, [x3]),
            2 => a64!(a; strh w1, [x3]),
            4 => a64!(a; str w1, [x3]),
            _ => a64!(a; str x1, [x3]),
        }
        if hit == Hit::Counted {
            a64!(a; mov w1, 1);
            a.st8(2, offset_of!(Line, dirty), 1);
            a.ld64(1, CTX, offset_of!(Ctx<P>, store_hit));
            a64!(a; add X(HITS), X(HITS), x1);
        }
        update(a, f);
    } else {
        match f.size {
            1 => a64!(a; ldrsb w1, [x3]),
            2 => a64!(a; ldrsh w1, [x3]),
            4 => a64!(a; ldr w1, [x3]),
            _ => a64!(a; ldr x1, [x3]),
        }
        // (The base first: a load into its own base register leaves the data.)
        update(a, f);
        if f.size == 8 {
            a.st64(CPU, f.data, 1);
        } else {
            a.st32(CPU, f.data, 1);
        }
        if hit == Hit::Counted {
            a64!(a; add XSP(HITS), XSP(HITS), 1);
        }
    }
    a.st64(RING, 0, 5);
    a64!(a; add XSP(RING), XSP(RING), 8);
}

/// The base register's update after the access (post-increment or pre-decrement).
fn update(a: &mut Asm, f: &Mem) {
    if f.inc || f.dec {
        let size = f.size;
        a.ld32(4, CPU, f.base);
        if f.dec {
            a64!(a; sub w4, w4, size);
        } else {
            a64!(a; add w4, w4, size);
        }
        a.st32(CPU, f.base, 4);
    }
}
