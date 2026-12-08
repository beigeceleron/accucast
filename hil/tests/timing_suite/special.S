! timing_suite: the probes that are not a body in a loop.

    .text
! Everything the interrupt probe runs, in fixed places in the I-cache (8 KB, direct
! mapped): the entry, the exit and the handler in entries 0 to about 60 (this block starts
! on an 8 KB boundary), every sled from entry 128 on. Nothing then evicts anything else,
! whichever sled runs; with them wherever the linker put them, a handler that shared an
! entry with the sled in use cost 24 cycles more.
    .balign 8192

! void ts_irq_seq(struct irq *q): the sled alone (mode 2) to bring it into the cache, the
! probe once for the handler and the exit, then the probe that counts.
    .globl _ts_irq_seq
_ts_irq_seq:
    sts.l   pr,@-r15
    mov.l   r8,@-r15
    mov.l   r9,@-r15
    mov     r4,r8
    mov.l   @(8,r8),r9
    mov     #2,r0
    mov.l   r0,@(8,r8)
    bsr     _ts_irq
    mov     r8,r4
    mov.l   r9,@(8,r8)
    bsr     _ts_irq
    mov     r8,r4
    bsr     _ts_irq
    mov     r8,r4
    mov.l   @r15+,r9
    mov.l   @r15+,r8
    lds.l   @r15+,pr
    rts
    nop

! ----- when does a timer interrupt arrive? -------------------------------------------
! void ts_irq(struct irq *q):   0 k (TCNT1 at the start), 4 delay (passes of a 2-instruction
! loop before the start), 8 mode (0: a sled of ADD #1,R2, one a cycle; 1: SLEEP; 2: the
! sled with no timer, to bring it into the I-cache),
! 12 counter 2's event mode, 16 the sled, 20 TCR1 (0x20: Pck/4), 24 a word the store
! sled writes
! TMU1 counts k down at Pck/4 with its interrupt at priority 15 and nothing else
! enabled; counter 1 starts with it and the handler stops it. The handler records SPC
! and the sled's count, and returns to the exit with interrupts masked again.
    .globl _ts_irq
_ts_irq:
    mov.l   r8,@-r15
    mov.l   r9,@-r15
    mov.l   r10,@-r15
    mov.l   r11,@-r15
    mov.l   r12,@-r15
    mov.l   r13,@-r15
    mov.l   r14,@-r15
    sts.l   pr,@-r15
    mov     r4,r14
    stc     sr,r8
    stc     vbr,r9
    mov.l   .Ltmu,r12
    mov.l   .Lintc,r11
    mov.b   @(4,r12),r0
    mov     r0,r10                      ! TSTR as it was
    mov     #0,r0
    mov.b   r0,@(4,r12)                 ! every timer stopped
    mov.w   @(4,r11),r0
    mov     r0,r13                      ! IPRA as it was
    mov.w   .Lipra,r0
    mov.w   r0,@(4,r11)                 ! TMU1 at 15, the rest off
    mov     #-1,r1
    mov.l   r1,@(0x14,r12)              ! TCOR1
    mov.l   @r14,r1
    mov.l   r1,@(0x18,r12)              ! TCNT1 = k
    mov.l   @(20,r14),r1
    mov     #0x1C,r0
    mov.w   r1,@(r0,r12)                ! TCR1: UNIE, and the prescaler asked for
    mov.l   .Lvec,r1
    ldc     r1,vbr
    mov.l   .Lout,r1
    mov     #0,r0
    mov.l   r0,@r1                      ! no SPC yet
    mov.l   .Lpmcr,r7
    mov     #0x23,r0
    mov.w   r0,@r7                      ! counter 1 stopped,
    mov.w   .Lclr,r0
    mov.w   r0,@r7                      ! cleared;
    mov.l   @(12,r14),r0                ! counter 2 in the mode asked for: stopped,
    mov.w   r0,@(4,r7)
    mov.w   .Lclr2,r1
    or      r1,r0
    mov.w   r0,@(4,r7)                  ! cleared,
    mov.w   .Lrun2,r1
    or      r1,r0
    mov.w   r0,@(4,r7)                  ! running from here
    mov.w   .Lrun,r6                    ! counter 1 is started below
    mov.l   @(4,r14),r3
    tst     r3,r3
    bt      2f
1:  dt      r3
    bf      1b
2:  mov     #0,r2
    mov.l   .Lunmask,r1
    mov     r8,r5
    and     r1,r5                       ! SR with IMASK = 0
    mov.l   @(8,r14),r4
    mov.l   @(16,r14),r3                ! the sled
    fldi1   fr0
    fldi1   fr1
    mov     #2,r0                       ! TSTR: TMU1,
    mov     r4,r1
    add     #-2,r1
    tst     r1,r1
    bf      4f
    mov     #0,r0                       ! or in mode 2 nothing: the sled runs to its end
4:  mov     r4,r1
    ldc     r5,sr
    mov.w   r6,@r7                      ! counter 1 runs
    mov.b   r0,@(4,r12)                 ! TMU1 runs
    dt      r1
    bt      3f
    jmp     @r3
    nop
3:  sleep
    nop
    nop
    .globl  _ts_irq_exit
_ts_irq_exit:
    mov     #0,r0
    mov.b   r0,@(4,r12)                 ! stop
    mov     #0x1C,r0
    mov     #0,r1
    mov.w   r1,@(r0,r12)                ! TCR1 clear
    mov.l   .Lpmcr,r7
    mov     #0x23,r0
    mov.w   r0,@r7
    mov.l   @(12,r14),r0
    mov.w   r0,@(4,r7)                  ! counter 2 stops
    ldc     r8,sr
    ldc     r9,vbr
    mov     r13,r0
    mov.w   r0,@(4,r11)                 ! IPRA back
    mov     r10,r0
    mov.b   r0,@(4,r12)                 ! timers back
    lds.l   @r15+,pr
    mov.l   @r15+,r14
    mov.l   @r15+,r13
    mov.l   @r15+,r12
    mov.l   @r15+,r11
    mov.l   @r15+,r10
    mov.l   @r15+,r9
    rts
    mov.l   @r15+,r8
    .align  2
.Ltmu:    .long 0xFFD80000
.Lintc:   .long 0xFFD00000
.Lvec:    .long ts_vec
.Lout:    .long _ts_irq_out
.Lpmcr:   .long 0xFF000084
.Lunmask: .long 0xFFFFFF0F
.Lipra:   .word 0x0F00
.Lclr:    .word 0x2023
.Lrun:    .word 0xC023
.Lclr2:   .word 0x2000
.Lrun2:   .word 0xC000

! The sleds: what is running when the interrupt comes. Each ends by leaving.
    .macro SLED name, count
    .balign 8192
    .space  4096
    .globl  _ts_sled_\name
_ts_sled_\name:
    .rept   \count
    S_\name
    .endr
    mov.l   1f,r0
    jmp     @r0
    nop
    .align  2
1:  .long   _ts_irq_exit
    .endm
    .macro S_add
    add     #1,r2
    .endm
    .macro S_addnop
    add     #1,r2
    nop
    .endm
    .macro S_nopadd
    nop
    add     #1,r2
    .endm
    .macro S_stc
    stc     gbr,r3
    .endm
    .macro S_mull
    mul.l   r2,r3
    .endm
    .macro S_fdiv
    fdiv    fr0,fr1
    .endm
    .macro S_ld
    mov.l   @r15,r3
    .endm
    .macro S_bra
    bra     1f
    add     #1,r2
1:
    .endm
    .macro S_ldadd
    mov.l   @r15,r3
    add     r3,r2
    .endm
    .macro S_st
    mov.l   r3,@(24,r14)
    .endm
    .macro S_stadd
    mov.l   r3,@(24,r14)
    add     #1,r2
    .endm
SLED add, 1500
SLED addnop, 1000
SLED nopadd, 1000
SLED stc, 700
SLED mull, 700
SLED fdiv, 150
SLED ld, 1400
SLED bra, 700
SLED ldadd, 700
SLED st, 1400
SLED stadd, 700

! void ts_set_ccr(uint32_t v): to be called through its P2 address.
    .align  5
    .globl _ts_set_ccr
_ts_set_ccr:
    mov.l   1f,r1
    mov.l   r4,@r1
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    rts
    nop
    .align  2
1:  .long   0xFF00001C

! The vectors: VBR + 0x100 (anything unexpected: record EXPEVT, leave) and + 0x600.
    .align  5
ts_vec:
    .space  0x100
    mov.l   .Hexpevt,r1
    mov.l   @r1,r0
    mov.l   .Hbad,r1
    or      r1,r0
    mov.l   .Gout,r1
    mov.l   r0,@r1
    mov.l   .Gexit,r0
    ldc     r0,spc
    stc     ssr,r0
    or      #0xF0,r0
    ldc     r0,ssr
    rte
    nop
    .align  2
.Hexpevt: .long 0xFF000024
.Hbad:    .long 0xEEEE0000
.Gout:    .long _ts_irq_out
.Gexit:   .long _ts_irq_exit
    .space  0x600 - (. - ts_vec)
    mov.l   .Hpmcr,r1
    mov     #0x23,r0
    mov.w   r0,@r1                      ! stop counter 1
    mov.l   .Htcr1,r1
    mov     #0,r0
    mov.w   r0,@r1                      ! TCR1 = 0: flag and enable off
    mov.l   .Hout,r1
    stc     spc,r0
    mov.l   r0,@r1
    stc     r2_bank,r0
    mov.l   r0,@(4,r1)
    mov.l   @(12,r1),r0                 ! a delay of 3 cycles a pass, set by the caller,
    tst     r0,r0
    bt      2f
1:  dt      r0
    bf      1b
2:  mov.l   .Htcnt1,r0
    mov.l   @r0,r0
    mov.l   r0,@(8,r1)                  ! then how far TMU1 has counted on since it underflowed
    mov.l   .Hexit,r0
    ldc     r0,spc
    stc     ssr,r0
    or      #0xF0,r0
    ldc     r0,ssr
    rte
    nop
    .align  2
.Hpmcr:   .long 0xFF000084
.Htcr1:   .long 0xFFD8001C
.Htcnt1:  .long 0xFFD80018
.Hout:    .long _ts_irq_out
.Hexit:   .long _ts_irq_exit

! ----- the bus, access by access ------------------------------------------------------
! void ts_bus(uint32_t *buf, uint32_t addr, uint32_t n): n times, a 32-bit read of addr,
! then counter 1's low word and the refresh counter RTCNT into buf.
    .align  5
    .globl _ts_bus
_ts_bus:
    mov.l   .Lpmctr,r1
    mov.l   .Lrtcnt,r2
1:  mov.l   @r5,r0
    mov.l   @r1,r3
    mov.w   @r2,r7
    mov.l   r3,@r4
    mov.l   r7,@(4,r4)
    dt      r6
    bf/s    1b
    add     #8,r4
    rts
    nop
    .align  2
.Lpmctr:  .long 0xFF100008
.Lrtcnt:  .long 0xFF800020
