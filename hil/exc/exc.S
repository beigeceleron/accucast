/* Exception and interrupt scenarios for the console and for accucast-core.
 *
 * One binary, linked at 0xACE00000 (uncached RAM), run by hil/tests/exc_suite on the
 * console and by crates/accucast-core/examples/exc_suite_model.rs on the model; both print the
 * same lines so a diff shows where the model differs. See hil/exc/build.sh.
 *
 *   0x000  (zero)
 *   0x100  general exception vector     -> common handler, tag 1
 *   0x400  TLB miss vector              -> common handler, tag 2
 *   0x600  interrupt vector             -> common handler, tag 3
 *   0x800  exc_run(entry, state)        the trampoline
 *   ....   sc_* scenarios, listed in exc.sym
 *
 * Registers: r10 = 0xFF000000 (EXPEVT/TRA/TEA/INTEVT), r11 = 0xFFD00000 (INTC),
 * r12 = 0xFFD80000 (TMU), r13 = state. Scenarios may use r0-r9, r14 (and r15 if they put
 * it back); the handler uses only r0-r7 of bank 1, so bank 0 survives.
 *
 * State block (r13), 32-bit words:
 *    0  count of exceptions/interrupts taken
 *    1  resume pc   (every scenario sets it to its "9:" label)
 *    2  resume sr   (the privileged baseline; the handler restores it through SSR)
 *    4..11  results written by the scenarios (offsets 16..44)
 *   12..15  inputs set by the host (offsets 48..60)
 *   16..    records, 16 words each (offset 64 + 64*i), 8 kept:
 *            tag EXPEVT TRA TEA SPC SSR SGR SR INTEVT R15
 */
    .text
    .align 2
    .global _start
_start:
    .space 0x100 - (. - _start)

/* ---- vectors ---------------------------------------------------------------- */
    .org 0x100
vec_general:
    bra     common
    mov     #1, r7
/* The common handler lives between the vectors, at 0x200. */
    .org 0x200
common:                                  ! uses only bank 1 r0-r7 and literals
    mov.l   H_state, r1
    mov.l   @(0, r1), r0                ! count
    mov     r0, r2
    add     #1, r2
    mov.l   r2, @(0, r1)
    and     #7, r0
    shll2   r0
    shll2   r0
    shll2   r0                          ! (count & 7) * 64
    mov     r1, r2
    add     #64, r2
    add     r0, r2                      ! r2 = this record
    mov.l   H_regs, r3
    mov.l   r7, @r2
    mov.l   @(36, r3), r4               ! EXPEVT
    mov.l   r4, @(4, r2)
    mov.l   @(32, r3), r4               ! TRA
    mov.l   r4, @(8, r2)
    mov.l   @(12, r3), r4               ! TEA
    mov.l   r4, @(12, r2)
    stc     spc, r4
    mov.l   r4, @(16, r2)
    stc     ssr, r4
    mov.l   r4, @(20, r2)
    stc     sgr, r4
    mov.l   r4, @(24, r2)
    stc     sr, r4
    mov.l   r4, @(28, r2)
    mov.l   @(40, r3), r4               ! INTEVT
    mov.l   r4, @(32, r2)
    mov.l   r15, @(36, r2)
    ! interrupts: TMU2 (INTEVT 0x440) is the watchdog, TMU1 (0x420) the scenarios' own timer
    mov     r7, r0
    cmp/eq  #3, r0
    bf      1f
    mov.l   H_tmu, r3
    mov.l   H_regs, r5
    mov.l   @(40, r5), r4               ! INTEVT
    mov.l   H_wdev, r5
    cmp/eq  r5, r4
    bt      2f
    mov.b   @(4, r3), r0                ! scenario timer: stop TMU1, clear UNF and UNIE
    and     #0xFD, r0
    mov.b   r0, @(4, r3)
    mov     #0, r5
    mov     #0x1C, r0
    mov.w   r5, @(r0, r3)
    bra     1f
    nop
2:  mov.b   @(4, r3), r0                ! the watchdog: stop TMU2 and abandon the scenario
    and     #0xFB, r0
    mov.b   r0, @(4, r3)
    mov     #0, r5
    mov     #0x28, r0
    mov.w   r5, @(r0, r3)
    mov.l   H_abort, r4
    ldc     r4, spc
    mov.l   @(8, r1), r4
    ldc     r4, ssr
    rte
    nop
1:  mov.l   @(4, r1), r4
    ldc     r4, spc
    mov.l   @(8, r1), r4
    ldc     r4, ssr
    rte
    nop
    .align 2
H_state: .long 0xACE10000
H_regs:  .long 0xFF000000
H_tmu:   .long 0xFFD80000
H_wdev:  .long 0x440
H_abort: .long exc_abort

    .org 0x400
vec_tlb:
    bra     common
    mov     #2, r7
    .org 0x600
vec_irq:
    bra     common
    mov     #3, r7


/* ---- trampoline ---------------------------------------------------------------- */
    .org 0x800
    .global exc_run
exc_run:                                ! r4 = scenario entry, r5 = state block
    mov.l   r8, @-r15
    mov.l   r9, @-r15
    mov.l   r10, @-r15
    mov.l   r11, @-r15
    mov.l   r12, @-r15
    mov.l   r13, @-r15
    mov.l   r14, @-r15
    sts.l   pr, @-r15
    sts.l   fpscr, @-r15
    stc.l   vbr, @-r15
    stc.l   gbr, @-r15
    stc.l   sr, @-r15
    mov     r5, r13
    mov.l   L_regs, r10
    mov.l   L_intc, r11
    mov.l   L_tmu, r12
    mov.l   L_sr, r0
    ldc     r0, sr                      ! MD=1 RB=0 BL=0 IMASK=15, FD=0
    mov.l   L_vbr, r0
    ldc     r0, vbr
    mov     #0, r0
    lds     r0, fpscr
    ldc     r0, gbr
    mov.l   r0, @(0, r13)
    mov.l   L_sr, r0
    mov.l   r0, @(8, r13)
    ! a private stack and clean exception registers, so every scenario starts alike
    mov.l   r15, @(12, r13)
    mov.l   L_stack, r15
    mov     #0, r0
    mov.l   r0, @(12, r10)              ! TEA
    mov.l   r0, @(32, r10)              ! TRA
    mov.l   r0, @(36, r10)              ! EXPEVT
    mov.l   r0, @(40, r10)              ! INTEVT
    ! watchdog: TMU2 one-shot at priority 15, about 1.3 s (TCOR2 0x20, TCNT2 0x24, TCR2 0x28)
    mov.b   @(4, r12), r0
    and     #0xFB, r0
    mov.b   r0, @(4, r12)               ! stop TMU2
    mov.l   L_wd, r1
    mov.l   r1, @(0x20, r12)
    mov.l   r1, @(0x24, r12)
    mov     #0x20, r1                   ! UNIE, Pck/4
    mov     #0x28, r0
    mov.w   r1, @(r0, r12)
    mov.w   @(4, r11), r0               ! IPRA: TMU2 priority 15
    or      #0xF0, r0
    mov.w   r0, @(4, r11)
    mov.b   @(4, r12), r0
    or      #4, r0
    mov.b   r0, @(4, r12)               ! start
    jsr     @r4
    nop
exc_ret:
    mov.l   L_state2, r13
    mov.l   @(12, r13), r15
    mov.l   L_tmu, r12
    mov.b   @(4, r12), r0               ! stop the watchdog
    and     #0xFB, r0
    mov.b   r0, @(4, r12)
    mov     #0, r1
    mov     #0x28, r0
    mov.w   r1, @(r0, r12)              ! TCR2 clear
    ldc.l   @r15+, sr
    ldc.l   @r15+, gbr
    ldc.l   @r15+, vbr
    lds.l   @r15+, fpscr
    lds.l   @r15+, pr
    mov.l   @r15+, r14
    mov.l   @r15+, r13
    mov.l   @r15+, r12
    mov.l   @r15+, r11
    mov.l   @r15+, r10
    mov.l   @r15+, r9
    rts
    mov.l   @r15+, r8
exc_abort:                               ! the watchdog's destination: give up on the scenario
    mov.l   L_state2, r13
    mov     #1, r0
    mov.l   L_flag, r1
    mov.l   r0, @r1
    bra     exc_ret
    nop
    .align 2
L_wd:     .long 0x00FFFFFF
L_state2: .long 0xACE10000
L_flag:   .long 0xACE10244
L_regs: .long 0xFF000000
L_intc: .long 0xFFD00000
L_tmu:  .long 0xFFD80000
L_sr:   .long 0x400000E0
L_vbr:  .long 0xACE00000
L_stack: .long 0xACE11000

/* ---- scenario helpers ------------------------------------------------------ */
    .macro SETUP
    mova    9f, r0
    mov.l   r0, @(4, r13)
    .endm
    .macro ALIGN9                        /* the resume point, longword aligned; the padding is nops */
    .p2alignw 2, 0x0009
    .endm
    .macro RET
    rts
    nop
    .endm
    .macro ENTER_USER                    /* to the P0 alias of this code, then SR.MD = 0 (uses r0, r6, r7) */
    mova    7f, r0
    mov     r0, r6
    shll    r6
    shll    r6
    shll    r6
    shlr    r6
    shlr    r6
    shlr    r6                           ! 0xACE0xxxx -> 0x0CE0xxxx
    jmp     @r6
    nop
    .p2alignw 2, 0x0009
7:  stc     sr, r6
    mov     #1, r7
    shll16  r7
    shll8   r7
    shll2   r7
    shll2   r7
    shll2   r7                           ! 1 << 30
    not     r7, r7
    and     r7, r6
    ldc     r6, sr
    .endm
    .macro SET_FD                        /* sets SR.FD (uses r6, r7) */
    stc     sr, r6
    mov     #1, r7
    shll16  r7
    shlr    r7                           ! 0x8000
    or      r7, r6
    ldc     r6, sr
    .endm
    .macro TOUCH_RESULTS                 /* r4 = &results[0] */
    mov     r13, r4
    add     #16, r4
    .endm

    .align 2

/* ---- TRAPA ---------------------------------------------------------------------- */
    .global sc_trapa
sc_trapa:
    SETUP
    trapa   #0x20
    ALIGN9
9:  RET

    .global sc_trapa_ff
sc_trapa_ff:
    SETUP
    trapa   #0xFF
    ALIGN9
9:  RET

    .global sc_trapa_slot
sc_trapa_slot:
    SETUP
    bra     1f
    trapa   #1
1:  ALIGN9
9:  RET

/* ---- illegal instructions ------------------------------------------------------- */
    .global sc_illegal
sc_illegal:
    SETUP
    .word   0xFFFF
    ALIGN9
9:  RET

    .global sc_illegal_zero
sc_illegal_zero:
    SETUP
    .word   0x0000
    ALIGN9
9:  RET

    .global sc_illegal_slot
sc_illegal_slot:
    SETUP
    bra     1f
    .word   0xFFFF
1:  ALIGN9
9:  RET

    .global sc_slot_branch
sc_slot_branch:
    SETUP
    bra     1f
    bra     1f
    nop
1:  ALIGN9
9:  RET

    .global sc_slot_jmp
sc_slot_jmp:
    SETUP
    mov     #0, r1
    bra     1f
    jmp     @r1
    nop
1:  ALIGN9
9:  RET

    .global sc_slot_pcrel_l
sc_slot_pcrel_l:
    SETUP
    bra     1f
    .word   0xD000                       ! mov.l @(0,pc),r0
1:  ALIGN9
9:  RET

    .global sc_slot_pcrel_w
sc_slot_pcrel_w:
    SETUP
    bra     1f
    .word   0x9000                       ! mov.w @(0,pc),r0
1:  ALIGN9
9:  RET

    .global sc_slot_mova
sc_slot_mova:
    SETUP
    bra     1f
    .word   0xC700                       ! mova @(0,pc),r0
1:  ALIGN9
9:  RET

    .global sc_slot_bfs_not_taken
sc_slot_bfs_not_taken:
    SETUP
    sett
    bf/s    1f
    .word   0xD000
1:  ALIGN9
9:  RET

    .global sc_slot_bts_not_taken
sc_slot_bts_not_taken:
    SETUP
    clrt
    bt/s    1f
    .word   0xD000
1:  ALIGN9
9:  RET

    .global sc_slot_bf_taken_fine
sc_slot_bf_taken_fine:                   ! a legal slot: no exception
    SETUP
    clrt
    mov     #0, r2
    bf/s    1f
    add     #5, r2
1:  TOUCH_RESULTS
    mov.l   r2, @r4
    trapa   #0x7E
    ALIGN9
9:  RET

/* ---- address errors ---------------------------------------------------------- */
    .macro ADDRERR name, setup, insn
    .global sc_\name
sc_\name:
    SETUP
    mov     r13, r1
    mov     #-91, r0                    ! 0xFFFFFFA5, must survive a failing load
    mov     #0x33, r2
    \setup
    \insn
    ALIGN9
9:  TOUCH_RESULTS
    mov.l   r0, @r4
    mov.l   r1, @(4, r4)
    mov.l   r2, @(8, r4)
    RET
    .endm
    ADDRERR addr_read_l,   "add #1, r1",  "mov.l @r1, r0"
    ADDRERR addr_read_l2,  "add #2, r1",  "mov.l @r1, r0"
    ADDRERR addr_read_w,   "add #1, r1",  "mov.w @r1, r0"
    ADDRERR addr_write_l,  "add #1, r1",  "mov.l r2, @r1"
    ADDRERR addr_write_w,  "add #1, r1",  "mov.w r2, @r1"
    ADDRERR addr_read_inc, "add #1, r1",  "mov.l @r1+, r2"
    ADDRERR addr_write_dec,"add #1, r1",  "mov.l r2, @-r1"
    ADDRERR addr_read_pre, "add #4, r1",  "mov.l @(r0, r1), r2"
    ADDRERR addr_tas,      "mov #1, r3; shll8 r3; shll2 r3; add r3, r1; add #1, r1",  "tas.b @r1"
    ADDRERR addr_movca,    "add #1, r1",  "movca.l r0, @r1"
    ADDRERR addr_ocbi_ok,  "add #1, r1",  "ocbi @r1"             ! no alignment check: no exception
    ADDRERR addr_pref_ok,  "add #1, r1",  "pref @r1"             ! likewise

    .global sc_addr_fetch
sc_addr_fetch:                           ! jump to an odd address
    SETUP
    mova    9f, r0
    mov     r0, r1
    add     #1, r1
    jmp     @r1
    nop
    ALIGN9
9:  RET

    .global sc_addr_fetch_slot
sc_addr_fetch_slot:                      ! the bra's target is fine; the fetch is of the odd jmp target
    SETUP
    mova    9f, r0
    mov     r0, r1
    add     #1, r1
    bra     1f
    nop
1:  jmp     @r1
    nop
    ALIGN9
9:  RET

    .global sc_addr_slot_read
sc_addr_slot_read:
    SETUP
    mov     r13, r1
    add     #1, r1
    mov     #-91, r0
    bra     1f
    mov.l   @r1, r0
1:  ALIGN9
9:  TOUCH_RESULTS
    mov.l   r0, @r4
    RET

    .global sc_addr_slot_write
sc_addr_slot_write:
    SETUP
    mov     r13, r1
    add     #1, r1
    mov     #5, r2
    bra     1f
    mov.l   r2, @r1
1:  ALIGN9
9:  RET

/* ---- user mode ------------------------------------------------------------------ */
/* Each runs one instruction in user mode, then a TRAPA that only executes if the
 * instruction did not fault; either way the handler resumes at 9: in privileged mode. */
    .macro USERSC name, pre, insn
    .global sc_\name
sc_\name:
    SETUP
    mov     #0, r2
    \pre
    ENTER_USER
    \insn
    trapa   #0x7E
    ALIGN9
9:  TOUCH_RESULTS
    mov.l   r2, @r4
    RET
    .endm
    USERSC user_ldc_vbr,   "mov #0, r2",              "ldc r2, vbr"
    USERSC user_stc_vbr,   "mov #0, r2",              "stc vbr, r2"
    USERSC user_stc_sr,    "mov #0, r2",              "stc sr, r2"
    USERSC user_ldc_sr,    "mov #0, r2",              "ldc r2, sr"
    USERSC user_ldc_ssr,   "mov #0, r2",              "ldc r2, ssr"
    USERSC user_stc_spc,   "mov #0, r2",              "stc spc, r2"
    USERSC user_stc_sgr,   "mov #0, r2",              "stc sgr, r2"
    USERSC user_ldc_bank,  "mov #0, r2",              "ldc r2, r0_bank"
    USERSC user_stc_bank,  "mov #0, r2",              "stc r1_bank, r2"
    USERSC user_ldc_gbr,   "mov #1, r2",              "ldc r2, gbr"
    USERSC user_stc_gbr,   "mov #1, r2",              "stc gbr, r2"
    USERSC user_ldc_fpscr, "mov #0, r2",              "lds r2, fpscr"
    USERSC user_sts_pr,    "mov #0, r2",              "sts pr, r2"
    USERSC user_sleep,     "mov #0, r2",              "sleep"
    USERSC user_rte,       "mov #0, r2",              "rte; nop"
    USERSC user_ldtlb,     "mov #0, r2",              "ldtlb"
    USERSC user_ocbi,      "mov r13, r1; shll r1; shll r1; shll r1; shlr r1; shlr r1; shlr r1", "ocbi @r1"
    USERSC user_pref,      "mov r13, r1; shll r1; shll r1; shll r1; shlr r1; shlr r1; shlr r1", "pref @r1"
    USERSC user_ocbp,      "mov r13, r1; shll r1; shll r1; shll r1; shlr r1; shlr r1; shlr r1", "ocbp @r1"
    USERSC user_ocbwb,     "mov r13, r1; shll r1; shll r1; shll r1; shlr r1; shlr r1; shlr r1", "ocbwb @r1"
    USERSC user_movca,     "mov r13, r1; shll r1; shll r1; shll r1; shlr r1; shlr r1; shlr r1; mov #32, r3; shll8 r3; add r3, r1", "movca.l r0, @r1"
    USERSC user_ocbi_p2,   "mov r13, r1",             "ocbi @r1"
    USERSC user_ocbp_p2,   "mov r13, r1",             "ocbp @r1"
    USERSC user_ocbwb_p2,  "mov r13, r1",             "ocbwb @r1"
    USERSC user_pref_p2,   "mov r13, r1",             "pref @r1"
    USERSC user_movca_p2,  "mov r13, r1; mov #32, r3; shll8 r3; add r3, r1", "movca.l r0, @r1"
    USERSC user_pref_sq,   "mov #-32, r1; shll16 r1; shll8 r1", "pref @r1"
    USERSC user_ocbi_sq,   "mov #-32, r1; shll16 r1; shll8 r1", "ocbi @r1"
    USERSC user_tas_p1,    "mov #-116, r1; shll16 r1; shll8 r1", "tas.b @r1"
    USERSC user_fmov_ld_p1,"mov #-116, r1; shll16 r1; shll8 r1", "fmov.s @r1, fr0"
    USERSC user_fmov_st_p1,"mov #-116, r1; shll16 r1; shll8 r1", "fmov.s fr0, @r1"
    USERSC user_jmp_p1,    "mov #-116, r1; shll16 r1; shll8 r1", "jmp @r1; nop"
    USERSC user_jmp_p2,    "mov #-84, r1; shll16 r1; shll8 r1",  "jmp @r1; nop"
    USERSC user_trapa,     "mov #0, r2",              "nop"
    USERSC user_ldc_vbr_slot, "mov #0, r2",           "bra 1f; ldc r2, vbr; 1:"

    .macro USERMEM name, setup, insn
    .global sc_\name
sc_\name:
    SETUP
    mov     #0x44, r2
    \setup
    ENTER_USER
    mov     #-91, r0
    \insn
    trapa   #0x7E
    ALIGN9
9:  TOUCH_RESULTS
    mov.l   r0, @r4
    mov.l   r2, @(4, r4)
    RET
    .endm
    /* r1 = address under test */
    USERMEM user_read_p0,  "mov r13, r1; shll r1; shll r1; shll r1; shlr r1; shlr r1; shlr r1", "mov.l @r1, r0"
    USERMEM user_write_p0, "mov r13, r1; shll r1; shll r1; shll r1; shlr r1; shlr r1; shlr r1; add #0x40, r1", "mov.l r2, @r1"
    USERMEM user_read_p1,  "mov #-116, r1; shll16 r1; shll8 r1", "mov.l @r1, r0"
    USERMEM user_write_p1, "mov #-116, r1; shll16 r1; shll8 r1", "mov.l r2, @r1"
    USERMEM user_read_p2,  "mov #-84, r1; shll16 r1; shll8 r1",  "mov.l @r1, r0"
    USERMEM user_read_p4,  "mov #-1, r1; shll16 r1; shll8 r1; add #0x24, r1", "mov.l @r1, r0"
    USERMEM user_write_p4, "mov #-1, r1; shll16 r1; shll8 r1; add #0x0C, r1", "mov.l r2, @r1"
    USERMEM user_write_sq, "mov #-32, r1; shll16 r1; shll8 r1", "mov.l r2, @r1"
    USERMEM user_read_sq,  "mov #-32, r1; shll16 r1; shll8 r1", "mov.l @r1, r0"
    USERMEM user_read_p3,  "mov #-100, r1; shll16 r1; shll8 r1", "mov.l @r1, r0"
    USERMEM user_odd_p1,   "mov #-116, r1; shll16 r1; shll8 r1; add #1, r1", "mov.l @r1, r0"

/* ---- FPU disabled (SR.FD = 1) ---------------------------------------------------- */
    .macro FDSC name, insn
    .global sc_\name
sc_\name:
    SETUP
    mov     #0, r2
    mov     r13, r1
    SET_FD
    \insn
    trapa   #0x7E
    ALIGN9
9:  TOUCH_RESULTS
    mov.l   r2, @r4
    RET
    .endm
    FDSC fd_fadd,       "fadd fr1, fr0"
    FDSC fd_fmov,       "fmov fr1, fr0"
    FDSC fd_fldi0,      "fldi0 fr0"
    FDSC fd_fcmp,       "fcmp/eq fr1, fr0"
    FDSC fd_fabs,       "fabs fr0"
    FDSC fd_frchg,      "frchg"
    FDSC fd_fschg,      "fschg"
    FDSC fd_lds_fpscr,  "lds r2, fpscr"
    FDSC fd_sts_fpscr,  "sts fpscr, r2"
    FDSC fd_lds_fpul,   "lds r2, fpul"
    FDSC fd_sts_fpul,   "sts fpul, r2"
    FDSC fd_fsts,       "fsts fpul, fr0"
    FDSC fd_flds,       "flds fr0, fpul"
    FDSC fd_fmov_ld,    "fmov.s @r1, fr0"
    FDSC fd_fmov_st,    "fmov.s fr0, @r1"
    FDSC fd_lds_l_fpscr,"lds.l @r1+, fpscr"
    FDSC fd_float,      "float fpul, fr0"
    FDSC fd_ftrc,       "ftrc fr0, fpul"
    FDSC fd_fsca,       "fsca fpul, dr0"
    FDSC fd_ftrv,       "ftrv xmtrx, fv0"
    FDSC fd_slot,       "bra 1f; fadd fr1, fr0; 1:"

/* ---- FPU exceptions: FPSCR enable bits (I=0x80 U=0x100 O=0x200 Z=0x400 V=0x800), DN=0x40000 */
    .macro FESC name, fpscr, insn, a, b
    .global sc_\name
sc_\name:
    SETUP
    mov.l   8f, r1
    mov.l   7f, r2
    mov.l   6f, r3
    lds     r1, fpul
    fsts    fpul, fr0
    lds     r2, fpul
    fsts    fpul, fr1
    lds     r3, fpscr
    \insn
    trapa   #0x7E
    ALIGN9
9:  TOUCH_RESULTS
    sts     fpscr, r3
    mov.l   r3, @r4
    sts     fpul, r3
    mov.l   r3, @(12, r4)
    mov     #0, r3
    lds     r3, fpscr
    mov.l   r4, @-r15
    add     #4, r4
    fmov.s  fr0, @r4
    add     #4, r4
    fmov.s  fr1, @r4
    mov.l   @r15+, r4
    RET
    .align 2
8:  .long \a
7:  .long \b
6:  .long \fpscr
    .endm
    FESC fe_inexact,        0x80,    "fdiv fr1, fr0",  0x3F800000, 0x40400000
    FESC fe_inexact_off,    0x0,     "fdiv fr1, fr0",  0x3F800000, 0x40400000
    FESC fe_div0,           0x400,   "fdiv fr1, fr0",  0x3F800000, 0x00000000
    FESC fe_div0_off,       0x0,     "fdiv fr1, fr0",  0x3F800000, 0x00000000
    FESC fe_invalid,        0x800,   "fdiv fr1, fr0",  0x00000000, 0x00000000
    FESC fe_invalid_off,    0x0,     "fdiv fr1, fr0",  0x00000000, 0x00000000
    FESC fe_overflow,       0x200,   "fmul fr1, fr0",  0x7F7FFFFF, 0x40000000
    FESC fe_underflow,      0x140100,"fmul fr1, fr0",  0x00800000, 0x3F000000
    FESC fe_underflow_dn0,  0x100,   "fmul fr1, fr0",  0x00800000, 0x3F000000
    FESC fe_denorm_dn0,     0x0,     "fadd fr1, fr0",  0x3F800000, 0x00400000
    FESC fe_denorm_dn1,     0x40000, "fadd fr1, fr0",  0x3F800000, 0x00400000
    FESC fe_denorm_res_dn0, 0x0,     "fmul fr1, fr0",  0x00800000, 0x3F000000
    FESC fe_snan_gt,        0x800,   "fcmp/gt fr1, fr0", 0x7FC00000, 0x3F800000
    FESC fe_qnan_gt,        0x800,   "fcmp/gt fr1, fr0", 0x7FBFFFFF, 0x3F800000
    FESC fe_sqrt_neg,       0x800,   "fsqrt fr0",      0xBF800000, 0x00000000
    FESC fe_float_inexact,  0x80,    "float fpul, fr0", 0x00000000, 0x01000001
    FESC fe_ftrc_inf,       0x800,   "ftrc fr0, fpul", 0x7F800000, 0x00000000
    FESC fe_ftrc_big,       0x800,   "ftrc fr0, fpul", 0x4F000000, 0x00000000
    FESC fe_fsrra_inexact,  0x80,    "fsrra fr0",      0x40000000, 0x00000000
    FESC fe_fsca_inexact,   0x80,    "fsca fpul, dr0", 0x00000000, 0x00000001
    FESC fe_fmac_inexact,   0x80,    "fmac fr0, fr1, fr1", 0x3F800000, 0x3F800001
    FESC fe_slot,           0x80,    "bra 1f; fdiv fr1, fr0; 1:", 0x3F800000, 0x40400000
    FESC fe_all_enabled_ok, 0xF80,   "fadd fr1, fr0",  0x3F800000, 0x3F800000
    /* Exact operations under one enable bit each, DN 0 and 1: any FPU exception here is
     * one the hardware raises before knowing the result (2026-11-29 probe). */
    FESC fx_fadd_i0, 0x80, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_i1, 0x40080, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_u0, 0x100, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_u1, 0x40100, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_o0, 0x200, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_o1, 0x40200, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_z0, 0x400, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_z1, 0x40400, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_v0, 0x800, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fadd_v1, 0x40800, "fadd fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_i0, 0x80, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_i1, 0x40080, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_u0, 0x100, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_u1, 0x40100, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_o0, 0x200, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_o1, 0x40200, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_z0, 0x400, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_z1, 0x40400, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_v0, 0x800, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsub_v1, 0x40800, "fsub fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_i0, 0x80, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_i1, 0x40080, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_u0, 0x100, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_u1, 0x40100, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_o0, 0x200, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_o1, 0x40200, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_z0, 0x400, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_z1, 0x40400, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_v0, 0x800, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fmul_v1, 0x40800, "fmul fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_i0, 0x80, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_i1, 0x40080, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_u0, 0x100, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_u1, 0x40100, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_o0, 0x200, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_o1, 0x40200, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_z0, 0x400, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_z1, 0x40400, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_v0, 0x800, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fdiv_v1, 0x40800, "fdiv fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsqrt_i0, 0x80, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_i1, 0x40080, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_u0, 0x100, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_u1, 0x40100, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_o0, 0x200, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_o1, 0x40200, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_z0, 0x400, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_z1, 0x40400, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_v0, 0x800, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fsqrt_v1, 0x40800, "fsqrt fr0", 0x3f800000, 0x00000000
    FESC fx_fmac_i0, 0x80, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_i1, 0x40080, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_u0, 0x100, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_u1, 0x40100, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_o0, 0x200, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_o1, 0x40200, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_z0, 0x400, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_z1, 0x40400, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_v0, 0x800, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_fmac_v1, 0x40800, "fmac fr0, fr1, fr1", 0x3f800000, 0x3f800000
    FESC fx_float_i0, 0x80, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_i1, 0x40080, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_u0, 0x100, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_u1, 0x40100, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_o0, 0x200, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_o1, 0x40200, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_z0, 0x400, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_z1, 0x40400, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_v0, 0x800, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_float_v1, 0x40800, "float fpul, fr0", 0x00000000, 0x00000001
    FESC fx_ftrc_i0, 0x80, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_i1, 0x40080, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_u0, 0x100, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_u1, 0x40100, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_o0, 0x200, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_o1, 0x40200, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_z0, 0x400, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_z1, 0x40400, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_v0, 0x800, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_ftrc_v1, 0x40800, "ftrc fr0, fpul", 0x3f800000, 0x00000000
    FESC fx_fcmpeq_i0, 0x80, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_i1, 0x40080, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_u0, 0x100, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_u1, 0x40100, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_o0, 0x200, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_o1, 0x40200, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_z0, 0x400, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_z1, 0x40400, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_v0, 0x800, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fcmpeq_v1, 0x40800, "fcmp/eq fr1, fr0", 0x3f800000, 0x3f800000
    FESC fx_fsrra_i0, 0x80, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_i1, 0x40080, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_u0, 0x100, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_u1, 0x40100, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_o0, 0x200, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_o1, 0x40200, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_z0, 0x400, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_z1, 0x40400, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_v0, 0x800, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fsrra_v1, 0x40800, "fsrra fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_i0, 0x80, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_i1, 0x40080, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_u0, 0x100, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_u1, 0x40100, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_o0, 0x200, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_o1, 0x40200, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_z0, 0x400, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_z1, 0x40400, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_v0, 0x800, "fabs fr0", 0x3f800000, 0x00000000
    FESC fx_fabs_v1, 0x40800, "fabs fr0", 0x3f800000, 0x00000000

/* ---- RTE and the SR it installs ----------------------------------------------- */
    .global sc_rte_sr
sc_rte_sr:
    SETUP
    mova    7f, r0
    ldc     r0, spc
    mov.l   8f, r1                       ! SSR: MD=1, IMASK=10
    ldc     r1, ssr
    rte
    stc     sr, r2                       ! the slot: which SR does it see?
    .p2alignw 2, 0x0009
7:  stc     sr, r3
    mov.l   6f, r1
    ldc     r1, sr                       ! baseline again
    TOUCH_RESULTS
    mov.l   r2, @r4
    mov.l   r3, @(4, r4)
    RET
    .align 2
8:  .long 0x400000A0
6:  .long 0x400000F0
9:  RET

    .global sc_rte_rb
sc_rte_rb:                               ! SSR selects bank 1; what does the slot read, and the target?
    SETUP
    mov     #11, r1
    ldc     r1, r0_bank                  ! bank 1 r0 = 11
    mov.l   6f, r1
    ldc     r1, r1_bank                  ! bank 1 r1 = baseline SR, to get back
    mov.l   8f, r1
    ldc     r1, ssr                      ! MD=1, RB=1, IMASK=15
    mova    7f, r0
    ldc     r0, spc
    mov     #22, r0                      ! bank 0 r0 = 22
    rte
    mov     r0, r5                       ! slot: bank 0 r0 (22) or bank 1 r0 (11)?
    .p2alignw 2, 0x0009
7:  mov     r0, r6                       ! now bank 1: r0 = 11
    stc     sr, r7
    mov.l   r6, @(16, r13)
    mov.l   r7, @(20, r13)
    ldc     r1, sr                       ! r1 here is bank 1's r1: the baseline SR
    mov.l   r5, @(24, r13)               ! r5 is bank 0's again
    RET
    .align 2
8:  .long 0x600000F0
6:  .long 0x400000F0
9:  RET

    .global sc_ldc_sr_rb
sc_ldc_sr_rb:                            ! switching bank with LDC SR: is the next instruction already on bank 1?
    SETUP
    mov     #11, r1
    ldc     r1, r0_bank                  ! bank 1 r0 = 11
    mov.l   6f, r1
    ldc     r1, r1_bank                  ! bank 1 r1 = baseline SR
    mov     #22, r0                      ! bank 0 r0 = 22
    mov.l   8f, r1
    ldc     r1, sr                       ! RB = 1
    mov     r0, r5                       ! bank 1 r0 (11) if the swap is immediate
    mov.l   r5, @(16, r13)
    ldc     r1, sr                       ! r1 is bank 1's: the baseline, RB = 0 again
    RET
    .align 2
8:  .long 0x600000F0
6:  .long 0x400000F0
9:  RET

/* ---- opcode sweep ---------------------------------------------------------------- */
/* For every 16-bit opcode, twice (plain, and in the delay slot of a BRA), run it with every
 * register pointing at a scratch area of TRAPA #0x7E words, so that any branch, jump or load
 * that lands anywhere near ends in a handled exception. The first record's EXPEVT >> 4 is
 * stored as one byte per run in the table at 0xACE40000: 0 = ran and fell off the end without
 * an exception of its own... see below; 0xFE = skipped.
 *   byte = EXPEVT >> 4 of the first exception, or 0 if there was none (RTE returns directly).
 *   0x16 (TRAPA) therefore means "the opcode itself executed normally".
 * Skipped: SLEEP, LDTLB, LDC to SR/VBR, BRAF/BSRF and JMP/JSR @R0 (they would leave the sandbox). */
    .global sw_opsweep
sw_opsweep:
    sts     pr, r0
    mov.l   r0, @(44, r13)
    mova    9f, r0
    mov.l   r0, @(4, r13)
    mov.l   W_C37E, r3
    mov.l   W_SLED, r1
    mov.l   W_SLEDN, r2
1:  mov.l   r3, @r1
    add     #4, r1
    dt      r2
    bf      1b
    mov.l   W_SCRLO, r1
    mov.l   W_SCRN, r2
2:  mov.l   r3, @r1
    add     #4, r1
    dt      r2
    bf      2b
    mov.l   W_IDX, r1
    mov.l   @(4, r1), r0                ! first run: STATE + 0x304 (0 = from the start)
    mov.l   r0, @r1
sw_loop:
    mov.l   W_IDX, r1
    mov.l   @r1, r2                     ! r2 = run number: opcode * 2 + (1 if in a delay slot)
    mov.l   @(8, r1), r3                ! end: STATE + 0x308 (0 = all of them)
    tst     r3, r3
    bf      7f
    mov.l   W_LIM, r3
7:  cmp/eq  r3, r2
    bf      sw_run
    bra     sw_done
    nop
sw_run:
    mov.l   W_TCNT2, r4                 ! keep the watchdog from firing during a long sweep
    mov.l   W_WD, r5
    mov.l   r5, @r4
    mov     r2, r3
    shlr    r3                          ! r3 = opcode
    mov.l   W_SKIP, r6
3:  mov.w   @r6+, r7
    tst     r7, r7
    bt      4f
    mov.w   @r6+, r5
    extu.w  r5, r5
    mov     r3, r4
    and     r7, r4
    cmp/eq  r5, r4
    bf      3b
    mov     #-2, r1                     ! skipped: 0xFE
    bra     sw_store
    nop
4:  mov.l   W_SLOT, r4
    mov.l   W_C37E, r5
    mov     r2, r0
    tst     #1, r0
    bf      5f
    mov.w   r3, @r4                     ! plain: the opcode, then a TRAPA
    mov     r4, r6
    add     #2, r6
    mov.w   r5, @r6
    bra     6f
    nop
5:  mov.w   W_BRA, r6                   ! delay slot: BRA to SLOT+8, the opcode in its slot
    mov.w   r6, @r4
    mov     r4, r6
    add     #2, r6
    mov.w   r3, @r6
6:  mov     r4, r6
    add     #4, r6
    mov     #32, r7
7:  mov.l   r5, @r6                     ! SLOT+4 .. SLOT+0x84 back to TRAPA #0x7E
    add     #4, r6
    dt      r7
    bf      7b
    mov.l   W_SCR, r6
    add     #-64, r6
    mov     #48, r7
8:  mov.l   r5, @r6                     ! the scratch window around SCR
    add     #4, r6
    dt      r7
    bf      8b
    mov.l   W_SCR, r1
    ldc     r1, gbr
    mov.l   W_LAND, r1
    lds     r1, pr
    mov.l   @(4, r13), r1
    ldc     r1, spc
    mov.l   @(8, r13), r1
    ldc     r1, ssr
    mov     #0, r1
    lds     r1, fpscr
    mov.l   W_SCR, r1
    mov     r1, r2
    mov     r1, r3
    mov     r1, r4
    mov     r1, r5
    mov     r1, r6
    mov     r1, r7
    mov     r1, r8
    mov     r1, r9
    mov     r1, r10
    mov     r1, r11
    mov     r1, r12
    mov     r1, r13
    mov     r1, r14
    mov     r1, r15
    mov.l   W_SLOT, r0
    clrt                                ! T = 0, so only BF to itself would never end (skipped)
    jmp     @r0
    mov     #16, r0
    .p2alignw 2, 0x0009
9:  mov.l   W_STATE, r13
    mov.l   W_STACK, r15
    mov.l   @(0, r13), r0
    tst     r0, r0
    bt      sw_none
    mov     r13, r2
    add     #64, r2
    mov.l   @(4, r2), r1                ! EXPEVT of the first record
    shlr2   r1
    shlr2   r1
    bra     sw_store
    nop
sw_none:
    mov     #0, r1
sw_store:
    mov.l   W_IDX, r2
    mov.l   @r2, r3
    mov.l   W_TABLE, r4
    add     r3, r4
    mov.b   r1, @r4
    add     #1, r3
    mov.l   r3, @r2
    mov.l   W_STATE, r13
    mov     #0, r0
    mov.l   r0, @(0, r13)
    mov.l   W_STACK, r15
    bra     sw_loop
    nop
sw_done:
    mov.l   W_STATE, r13
    mov.l   W_STACK, r15
    mov.l   @(44, r13), r0
    lds     r0, pr
    rts
    nop
    .align 2
W_C37E:  .long 0xC37EC37E
W_SLED:  .long 0xACE22000
W_SLEDN: .long 0x1000
W_SCRLO: .long 0xACE30000
W_SCRN:  .long 0x400
W_IDX:   .long 0xACE10300
W_LIM:   .long 0x20000
W_SLOT:  .long 0xACE24000
W_SCR:   .long 0xACE30800
W_LAND:  .long 0xACE24100
W_STATE: .long 0xACE10000
W_STACK: .long 0xACE11000
W_TABLE: .long 0xACE40000
W_TCNT2: .long 0xFFD80024
W_WD:    .long 0x00FFFFFF
W_SKIP:  .long skiplist
W_BRA:   .word 0xA002
    .align 2
skiplist:
    .word 0xF0FF, 0x400E               ! ldc Rm,sr
    .word 0xF0FF, 0x4007               ! ldc.l @Rm+,sr
    .word 0xF0FF, 0x402E               ! ldc Rm,vbr
    .word 0xF0FF, 0x4027               ! ldc.l @Rm+,vbr
    .word 0xF0FF, 0x0023               ! braf Rm
    .word 0xF0FF, 0x0003               ! bsrf Rm
    .word 0xF0FF, 0x001B               ! sleep, and 0x0n1B: the console sleeps on every n (2026-11-29)
    .word 0xFFFF, 0x0038               ! ldtlb
    .word 0xFFFF, 0x402B               ! jmp @r0
    .word 0xFFFF, 0x400B               ! jsr @r0
    .word 0xFFFF, 0x8BFE               ! bf to itself
    .word 0, 0

/* sc_sq_readback: privileged write of 0x44 and 0x55 to SQ0 words 0 and 1, then read them
 * back (a user-mode read after a user-mode write returned 0 on the console). */
    .global sc_sq_readback
sc_sq_readback:
    SETUP
    mov     #-32, r1
    shll16  r1
    shll8   r1                           ! 0xE0000000
    mov     #0x44, r2
    mov     #0x55, r3
    mov.l   r2, @r1
    mov.l   r3, @(4, r1)
    mov.l   @r1, r5
    mov.l   @(4, r1), r6
    mov.l   r5, @(16, r13)
    mov.l   r6, @(20, r13)
    ALIGN9
9:  RET

/* ---- sandbox bisect -------------------------------------------------------------- */
/* sw_opsweep locked the console up on its first run whatever the opcode (NOP too) and
 * accucast-core does not. These build its sandbox up one step at a time, so the first one that
 * kills the console names the step: sled and scratch fill; then NOP; TRAPA in the slot with
 * ordinary registers; then GBR/PR/SPC/SSR/FPSCR as the sweep sets them; then every
 * register at the scratch area, r15 too, as the sweep does. Each records one TRAPA. */
sb_fill:                                ! fill the sled and the scratch area with TRAPA #0x7E
    mov.l   B_C37E, r3
    mov.l   B_SLED, r1
    mov.l   B_SLEDN, r2
1:  mov.l   r3, @r1
    add     #4, r1
    dt      r2
    bf      1b
    mov.l   B_SCRLO, r1
    mov.l   B_SCRN, r2
2:  mov.l   r3, @r1
    add     #4, r1
    dt      r2
    bf      2b
    rts
    nop
sb_slot:                                ! SLOT = NOP; TRAPA #0x7E, SLOT+4.. TRAPA
    mov.l   B_SLOT, r4
    mov.l   B_C37E, r5
    mov.w   B_NOP, r6
    mov.w   r6, @r4
    mov     r4, r6
    add     #2, r6
    mov.w   r5, @r6
    add     #2, r6
    mov     #32, r7
1:  mov.l   r5, @r6
    add     #4, r6
    dt      r7
    bf      1b
    rts
    nop

    .global sc_sb_fill
sc_sb_fill:
    SETUP
    sts     pr, r0
    mov.l   r0, @(44, r13)
    bsr     sb_fill
    nop
    mov.l   @(44, r13), r0
    lds     r0, pr
    ALIGN9
9:  RET

    .global sc_sb_jmp
sc_sb_jmp:
    SETUP
    sts     pr, r0
    mov.l   r0, @(44, r13)
    bsr     sb_fill
    nop
    bsr     sb_slot
    nop
    mov.l   B_SLOT, r0
    jmp     @r0
    nop
    ALIGN9
9:  mov.l   B_STATE, r13
    mov.l   @(44, r13), r0
    lds     r0, pr
    RET

    .global sc_sb_regs
sc_sb_regs:
    SETUP
    sts     pr, r0
    mov.l   r0, @(44, r13)
    bsr     sb_fill
    nop
    bsr     sb_slot
    nop
    mov.l   B_SCR, r1
    ldc     r1, gbr
    mov.l   B_LAND, r1
    lds     r1, pr
    mov.l   @(4, r13), r1
    ldc     r1, spc
    mov.l   @(8, r13), r1
    ldc     r1, ssr
    mov     #0, r1
    lds     r1, fpscr
    mov.l   B_SLOT, r0
    clrt
    jmp     @r0
    mov     #16, r0
    ALIGN9
9:  mov.l   B_STATE, r13
    mov.l   @(44, r13), r0
    lds     r0, pr
    RET

    .global sc_sb_all
sc_sb_all:
    SETUP
    sts     pr, r0
    mov.l   r0, @(44, r13)
    bsr     sb_fill
    nop
    bsr     sb_slot
    nop
    mov.l   B_SCR, r1
    ldc     r1, gbr
    mov.l   B_LAND, r1
    lds     r1, pr
    mov.l   @(4, r13), r1
    ldc     r1, spc
    mov.l   @(8, r13), r1
    ldc     r1, ssr
    mov     #0, r1
    lds     r1, fpscr
    mov.l   B_SCR, r1
    mov     r1, r2
    mov     r1, r3
    mov     r1, r4
    mov     r1, r5
    mov     r1, r6
    mov     r1, r7
    mov     r1, r8
    mov     r1, r9
    mov     r1, r10
    mov     r1, r11
    mov     r1, r12
    mov     r1, r13
    mov     r1, r14
    mov     r1, r15
    mov.l   B_SLOT, r0
    clrt
    jmp     @r0
    mov     #16, r0
    ALIGN9
9:  mov.l   B_STATE, r13
    mov.l   B_STACK, r15
    mov.l   @(44, r13), r0
    lds     r0, pr
    RET
    .align 2
B_C37E:  .long 0xC37EC37E
B_SLED:  .long 0xACE22000
B_SLEDN: .long 0x1000
B_SCRLO: .long 0xACE30000
B_SCRN:  .long 0x400
B_SLOT:  .long 0xACE24000
B_SCR:   .long 0xACE30800
B_LAND:  .long 0xACE24100
B_STATE: .long 0xACE10000
B_STACK: .long 0xACE11000
B_NOP:   .word 0x0009
    .align 2

/* sc_wd_spin: spin forever with interrupts at IMASK 14; only the TMU2 watchdog (priority
 * 15, about 1.3 s) ends it, so the result is "ABORTED by the watchdog" on both machines. */
    .global sc_wd_spin
sc_wd_spin:
    SETUP
1:  bra     1b
    nop
    ALIGN9
9:  RET

/* ---- interrupts: TMU1 underflow (INTEVT 0x420), priority in IPRA bits 11:8 ----------- */
/* TMU1 counts 0x2000 ticks of Pck/4 (about 1.3 ms) from ARM; the handler switches it off. */
    .macro ARM level
    mov.b   @(4, r12), r0
    and     #0xFD, r0
    mov.b   r0, @(4, r12)                ! stop TMU1
    mov     #0x20, r1
    shll8   r1                           ! 0x2000
    mov.l   r1, @(0x14, r12)             ! TCOR1
    mov.l   r1, @(0x18, r12)             ! TCNT1
    mov     #0x20, r1
    mov     #0x1C, r0
    mov.w   r1, @(r0, r12)               ! TCR1: UNIE, UNF cleared
    mov.w   @(4, r11), r0                ! IPRA
    mov     #0x0F, r2
    shll8   r2
    not     r2, r2
    and     r2, r0
    mov     #\level, r2
    shll8   r2
    or      r2, r0
    mov.w   r0, @(4, r11)
    mov.b   @(4, r12), r0
    or      #2, r0
    mov.b   r0, @(4, r12)                ! start TMU1
    .endm
    .macro DISARM
    mov.b   @(4, r12), r0
    and     #0xFD, r0
    mov.b   r0, @(4, r12)
    mov     #0, r1
    mov     #0x1C, r0
    mov.w   r1, @(r0, r12)
    .endm
    .macro SRVAL hi, lo                  /* SR = hi<<24 | lo */
    mov     #\hi, r0
    shll16  r0
    shll8   r0
    or      #\lo, r0
    ldc     r0, sr
    .endm
    .macro WAIT_FOR_IRQ                  /* spin on one delayed branch: an interrupt can only land on it */
1:  bra     1b
    nop
    .endm
    .macro TIMEOUT                       /* spin about 5 ms without a branch an interrupt could split */
    mov     #0x40, r2
    shll8   r2
1:  dt      r2
    bf      1b
    .endm
    .macro IRQ_RESULTS                   /* res0 = count so far (saved before the end), res1.. as given */
    DISARM
    TOUCH_RESULTS
    .endm

    .global sc_i_taken
sc_i_taken:
    SETUP
    ARM 5
    SRVAL 0x40, 0x00
    WAIT_FOR_IRQ
    ALIGN9
9:  IRQ_RESULTS
    RET

    .global sc_i_level15
sc_i_level15:                            ! priority 15 against IMASK 14
    SETUP
    ARM 15
    WAIT_FOR_IRQ
    ALIGN9
9:  IRQ_RESULTS
    RET

    .global sc_i_level0
sc_i_level0:                             ! priority 0: never delivered
    SETUP
    mov     #-1, r5
    ARM 0
    SRVAL 0x40, 0x00
    TIMEOUT
    mov.l   @(0, r13), r5                ! how many interrupts came in
    SRVAL 0x40, 0xE0
    trapa   #0x7E
    ALIGN9
9:  IRQ_RESULTS
    mov.l   r5, @r4
    RET

    .macro MASKED name, level, imask_hi, imask_lo, imask2_lo
    .global sc_\name
sc_\name:
    SETUP
    mov     #-1, r5
    ARM \level
    SRVAL \imask_hi, \imask_lo
    TIMEOUT
    mov.l   @(0, r13), r5                ! interrupts so far (expected 0)
    SRVAL 0x40, \imask2_lo               ! now lower the mask
    WAIT_FOR_IRQ
    ALIGN9
9:  IRQ_RESULTS
    mov.l   r5, @r4
    RET
    .endm
    MASKED i_mask_equal,   5, 0x40, 0x50, 0x40   /* IMASK == priority: held back; IMASK 4: taken */
    MASKED i_mask_above,   5, 0x40, 0x60, 0x00   /* IMASK 6 > 5 */
    MASKED i_bl,           5, 0x50, 0x00, 0x00   /* BL = 1 holds it back, then BL = 0 */

    .global sc_i_mask_below
sc_i_mask_below:                         ! IMASK 4 < priority 5: taken at once
    SETUP
    ARM 5
    SRVAL 0x40, 0x40
    WAIT_FOR_IRQ
    ALIGN9
9:  IRQ_RESULTS
    RET

    .global sc_i_latency
sc_i_latency:                            ! which instructions run after the LDC that unmasks?
    SETUP
    ARM 5
    SRVAL 0x40, 0xF0
    TIMEOUT
    mov     #0, r1
    mov     #0, r2
    mov     #0, r3
    mov     #0, r4
    mov     #0x40, r0
    shll16  r0
    shll8   r0
    ldc     r0, sr                       ! unmask
    mov     #1, r1
    mov     #2, r2
    mov     #3, r3
    mov     #4, r4
    WAIT_FOR_IRQ
    ALIGN9
9:  DISARM
    mov.l   r1, @(16, r13)
    mov.l   r2, @(20, r13)
    mov.l   r3, @(24, r13)
    mov.l   r4, @(28, r13)
    RET

    .global sc_i_slot_ldc
sc_i_slot_ldc:                           ! the unmasking LDC in a delay slot
    SETUP
    ARM 5
    SRVAL 0x40, 0xF0
    TIMEOUT
    mov     #0, r1
    mov     #0, r2
    mov     #0, r3
    mov     #0x40, r0
    shll16  r0
    shll8   r0
    bra     1f
    ldc     r0, sr
1:  mov     #1, r1
    mov     #2, r2
    mov     #3, r3
    WAIT_FOR_IRQ
    ALIGN9
9:  DISARM
    mov.l   r1, @(16, r13)
    mov.l   r2, @(20, r13)
    mov.l   r3, @(24, r13)
    RET

    .global sc_i_sleep
sc_i_sleep:
    SETUP
    ARM 5
    SRVAL 0x40, 0x00
    sleep
    mov     #7, r1
    WAIT_FOR_IRQ
    ALIGN9
9:  DISARM
    mov.l   r1, @(16, r13)
    RET

    .global sc_i_user
sc_i_user:                               ! an interrupt in user mode with IMASK 0
    SETUP
    ARM 5
    mova    7f, r0
    mov     r0, r6
    shll    r6
    shll    r6
    shll    r6
    shlr    r6
    shlr    r6
    shlr    r6                           ! the P0 alias of 7f
    ldc     r6, spc
    mov     #0, r1
    ldc     r1, ssr                      ! user mode, IMASK 0
    rte
    nop
    .p2alignw 2, 0x0009
7:  WAIT_FOR_IRQ
    ALIGN9
9:  IRQ_RESULTS
    RET

/* sc_ldc_sgr: are SH-4A's LDC Rm,SGR (0x4m3A) and LDC.L @Rm+,SGR (0x4m36), which the
 * SH7750 manual leaves out, real on the console? Each loads SGR and reads it straight back
 * with STC SGR, before any exception can overwrite it. res0 = SGR after LDC R1,SGR
 * (R1 = 0x12345678), res1 = SGR after LDC.L @R3+,SGR (@R3 = 0x9ABCDEF0), res2 = how far
 * R3 moved. */
    .global sc_ldc_sgr
sc_ldc_sgr:
    SETUP
    TOUCH_RESULTS
    mov.l   K_SGRV, r1
    .word   0x413A                      ! ldc r1, sgr
    stc     sgr, r2
    mov.l   r2, @r4
    mova    K_SGRW, r0
    mov     r0, r3
    .word   0x4336                      ! ldc.l @r3+, sgr
    stc     sgr, r5
    mov.l   r5, @(4, r4)
    sub     r0, r3
    mov.l   r3, @(8, r4)
    ALIGN9
9:  RET
    .align 2
K_SGRV: .long 0x12345678
K_SGRW: .long 0x9ABCDEF0

/* ---- sw_alias: what each listed opcode does to the machine ------------------------
 *
 * The opcodes in alias_ops.bin (a dozen ordinary instructions as controls, then every
 * opcode the console ran in sw_opsweep but accucast-core decodes as illegal) each run four
 * times, in sw_opsweep's sandbox (TRAPA sled around SLOT, the scratch area filled with
 * TRAPAs), entered by RTE (SPC = SLOT, SSR = the baseline SR with T = pass & 1):
 *   run 4k:   opcode k with T = 0, R0 = 0x40, Rn = SCR + (n - 8) * 0x40
 *   run 4k+1: opcode k with T = 1, R0 = 0x78, Rn = SCR + (8 - n) * 0x40
 *   run 4k+2: T = 0, random registers;  run 4k+3: T = 1, random with edge values
 * and GBR = SCR + 0x20, PR = LAND, MACH/MACL/FPUL and the FP banks distinct (alias_init),
 * FPSCR = 0. Scratch word k (from SCRLO) holds 0xC300C300 + ((k >> 8) << 16) + (k & 0xFF):
 * distinct values whose halves are all TRAPA, so a jump into it is caught and named.
 * Each run leaves a 256-byte record at RECBUF + 256 * (run - from):
 *    0 opcode | pass << 16     1 exceptions taken   2 EXPEVT  3 TRA  4 TEA  5 SPC  6 SSR
 *    7..22 R0..R15             23 MACH  24 MACL  25 GBR  26 PR  27 FPUL  28 FPSCR
 *   29 scratch words changed   30 index of the first (-1 none)  31 its value
 *   32..47 FR0..FR15           48..63 XF0..XF15
 * Inputs STATE+0x304 first run, +0x308 end (0 = all); out +0x300 next run, +0x30C 1 when
 * the list is finished; +0x314 holds the descriptor (alias_desc or fpu_desc: list, runs,
 * register table, FPSCR per pass). main.c runs it a chunk at a time and streams the
 * records out. */
    .global sw_alias
sw_alias:
    mov.l   A_DESC, r0
    bra     al_start
    nop
/* sw_fpu: the same over every 0xFnnn opcode, from the pointer registers (passes 0 and 1's
 * twice, since these include memory moves), with FPSCR = 0, PR, SZ, PR | SZ (fpu_desc). */
    .global sw_fpu
sw_fpu:
    mov.l   A_FDESC, r0
    bra     al_start
    nop
/* sw_user: sw_alias's list in user mode, from the P0 alias of SLOT with P0 pointers. */
    .global sw_user
sw_user:
    mov.l   A_UDESC, r0
    bra     al_start
    nop
/* sw_sbit: the 0x0nm8 group (m = 4..15) from four random register states, with SR.S = 1. */
    .global sw_sbit
sw_sbit:
    mov.l   A_SDESC, r0
    bra     al_start
    nop
/* sw_fpufr: every 0xFnnn opcode with FPSCR = FR, FR | PR, FR | SZ, FR | PR | SZ. */
    .global sw_fpufr
sw_fpufr:
    mov.l   A_RDESC, r0
    bra     al_start
    nop
/* sw_fpudn: every 0xFnnn opcode from an FP state of denormals and edge values, with
 * FPSCR = 0, PR, DN, DN | PR. */
    .global sw_fpudn
sw_fpudn:
    mov.l   A_NDESC, r0
    bra     al_start
    nop
/* sw_nless: the operand-less instructions of the 0x0nmx groups with every n, from
 * sw_sbit's random registers with SR.S = 1. */
    .global sw_nless
sw_nless:
    mov.l   A_LDESC, r0
    bra     al_start
    nop
/* sw_fimac: 0xFnmF from sw_fcnv's four random FP states (FPSCR 0, DN | RM, FR, 0). */
    .global sw_fimac
sw_fimac:
    mov.l   A_IDESC, r0
    bra     al_start
    nop
/* sw_fptiny: every 0xFnnn opcode from tiny values (sums and products near and below the
 * smallest normal), FPSCR = 0, DN, RM, DN | RM. */
    .global sw_fptiny
sw_fptiny:
    mov.l   A_TDESC, r0
    bra     al_start
    nop
/* sw_fcnv: FCNVSD, FCNVDS and FIPR with PR = 0 from four random FP states. */
    .global sw_fcnv
sw_fcnv:
    mov.l   A_CDESC, r0
al_start:
    mov.l   A_IDX, r1
    mov.l   r0, @(0x14, r1)             ! the descriptor: list, runs, registers, FPSCR x 4
    sts     pr, r0
    mov.l   r0, @(44, r13)
    mov.l   A_RESUME, r0
    mov.l   r0, @(4, r13)
    mov.l   A_IDX, r1
    mov.l   @(4, r1), r0
    mov.l   r0, @r1                     ! next run = first
    mov.l   A_RECBUF, r0
    mov.l   r0, @(16, r1)               ! record pointer
al_loop:
    mov.l   A_IDX, r1
    mov.l   @r1, r2                     ! r2 = run
    mov.l   @(0x14, r1), r3
    mov.l   @(4, r3), r3                ! runs in the list (4 per opcode)
    cmp/hs  r3, r2
    bf      1f
    mov     #1, r0
    mov.l   r0, @(12, r1)               ! the list is finished
    bra     al_exit
    nop
1:  mov.l   @(8, r1), r3
    tst     r3, r3
    bt      2f
    cmp/hs  r3, r2
    bf      2f
    bra     al_exit
    nop
2:  mov.l   A_TCNT2, r4                 ! keep the watchdog from firing
    mov.l   A_WD, r5
    mov.l   r5, @r4
    mov.l   A_C37E, r3                  ! the sled back to TRAPA #0x7E
    mov.l   A_SLED, r4
    mov.l   A_SLEDN, r5
3:  mov.l   r3, @r4
    add     #4, r4
    dt      r5
    bf      3b
    mov.l   A_SCRLO, r4                 ! the scratch pattern
    mov     #0, r5
    mov.l   A_SCRN, r6
    mov.l   A_PAT, r7
4:  mov     r5, r3
    shlr8   r3
    shll16  r3
    extu.b  r5, r0
    or      r0, r3
    add     r7, r3
    mov.l   r3, @r4
    add     #4, r4
    add     #1, r5
    cmp/eq  r6, r5
    bf      4b
    mov.l   A_CCR, r4                   ! invalidate the I-cache: a P0 run fetches through it
    mov.l   @r4, r0
    mov     #8, r5
    shll8   r5
    or      r5, r0
    mov.l   r0, @r4
    mov     r2, r3                      ! the opcode: list[run >> 2]
    shlr2   r3
    add     r3, r3
    mov.l   @(0x14, r1), r4
    mov.l   @r4, r4                     ! the list
    add     r3, r4
    mov.w   @r4, r3
    extu.w  r3, r3
    mov.l   A_SLOT, r4
    mov.w   r3, @r4                     ! SLOT = opcode; SLOT + 2 is TRAPA #0x7E
    mov.l   @(16, r1), r5
    mov     r2, r0
    and     #3, r0
    shll16  r0
    or      r3, r0
    mov.l   r0, @r5                     ! record word 0
    mov.l   A_STATE, r13
    mov     #0, r0
    mov.l   r0, @(0, r13)               ! no exceptions yet
    lds     r0, fpscr
    mov.l   A_IDX, r4                   ! this pass's MACH, MACL, FPUL, FR0..15, XF0..15
    mov.l   @(0x14, r4), r4
    mov     r2, r0
    and     #3, r0
    mov.l   @(32, r4), r5               ! bytes per pass (0: one state for all)
    mul.l   r0, r5
    mov.l   @(28, r4), r4
    sts     macl, r0
    add     r0, r4
    mov.l   @r4+, r0
    lds     r0, mach
    mov.l   @r4+, r0
    lds     r0, macl
    mov.l   @r4+, r0
    lds     r0, fpul
    fmov.s  @r4+, fr0
    fmov.s  @r4+, fr1
    fmov.s  @r4+, fr2
    fmov.s  @r4+, fr3
    fmov.s  @r4+, fr4
    fmov.s  @r4+, fr5
    fmov.s  @r4+, fr6
    fmov.s  @r4+, fr7
    fmov.s  @r4+, fr8
    fmov.s  @r4+, fr9
    fmov.s  @r4+, fr10
    fmov.s  @r4+, fr11
    fmov.s  @r4+, fr12
    fmov.s  @r4+, fr13
    fmov.s  @r4+, fr14
    fmov.s  @r4+, fr15
    frchg
    fmov.s  @r4+, fr0
    fmov.s  @r4+, fr1
    fmov.s  @r4+, fr2
    fmov.s  @r4+, fr3
    fmov.s  @r4+, fr4
    fmov.s  @r4+, fr5
    fmov.s  @r4+, fr6
    fmov.s  @r4+, fr7
    fmov.s  @r4+, fr8
    fmov.s  @r4+, fr9
    fmov.s  @r4+, fr10
    fmov.s  @r4+, fr11
    fmov.s  @r4+, fr12
    fmov.s  @r4+, fr13
    fmov.s  @r4+, fr14
    fmov.s  @r4+, fr15
    frchg
    mov.l   A_IDX, r4                   ! this pass's FPSCR
    mov.l   @(0x14, r4), r4
    mov     r2, r0
    and     #3, r0
    shll2   r0
    add     r4, r0
    mov.l   @(12, r0), r0
    lds     r0, fpscr
    mov.l   A_IDX, r0                   ! GBR and PR from the descriptor
    mov.l   @(0x14, r0), r0
    mov.l   @(44, r0), r5
    ldc     r5, gbr
    mov.l   @(48, r0), r5
    lds     r5, pr
    mov     r2, r0
    and     #3, r0
    shll2   r0
    shll2   r0
    shll2   r0                          ! pass * 64
    mov.l   A_IDX, r4
    mov.l   @(0x14, r4), r4
    mov.l   @(8, r4), r4
    add     r0, r4                      ! this pass's registers
    mov.l   A_IDX, r5                   ! where it runs and with what SR (T = pass & 1)
    mov.l   @(0x14, r5), r5
    mov.l   @(36, r5), r0
    ldc     r0, spc
    mov.l   @(40, r5), r5
    mov     r2, r0
    and     #1, r0
    or      r5, r0
    ldc     r0, ssr
    mov     r4, r0
    mov.l   @(4, r0), r1
    mov.l   @(8, r0), r2
    mov.l   @(12, r0), r3
    mov.l   @(16, r0), r4
    mov.l   @(20, r0), r5
    mov.l   @(24, r0), r6
    mov.l   @(28, r0), r7
    mov.l   @(32, r0), r8
    mov.l   @(36, r0), r9
    mov.l   @(40, r0), r10
    mov.l   @(44, r0), r11
    mov.l   @(48, r0), r12
    mov.l   @(52, r0), r13
    mov.l   @(56, r0), r14
    mov.l   @(60, r0), r15
    rte                                 ! to SLOT with SR = SSR
    mov.l   @r0, r0
    .align 2
A_RESUME: .long al_resume
A_IDX:    .long 0xACE10300
A_RECBUF: .long 0xACE60000
A_DESC:   .long alias_desc
A_FDESC:  .long fpu_desc
A_UDESC:  .long user_desc
A_CDESC:  .long fcnv_desc
A_SDESC:  .long sbit_desc
A_RDESC:  .long fpufr_desc
A_NDESC:  .long fpudn_desc
A_LDESC:  .long nless_desc
A_IDESC:  .long fimac_desc
A_TDESC:  .long fptiny_desc
A_CCR:    .long 0xFF00001C
A_TCNT2:  .long 0xFFD80024
A_WD:     .long 0x00FFFFFF
A_C37E:   .long 0xC37EC37E
A_SLED:   .long 0xACE22000
A_SLEDN:  .long 0x1000
A_SCRLO:  .long 0xACE30000
A_SCRN:   .long 0x400
A_PAT:    .long 0xC300C300
A_SLOT:   .long 0xACE24000
A_STATE:  .long 0xACE10000
A_INIT:   .long alias_init
A_GBR:    .long 0xACE30820
A_LAND:   .long 0xACE24100
    .align 2
al_resume:                              ! back from the TRAPA (or whatever stopped it)
    ldc     r0, r7_bank                 ! R0 to bank 1 for a moment
    mov.l   AB_IDX, r0
    mov.l   @(16, r0), r0
    add     #28, r0                     ! &R0
    mov.l   r1, @(4, r0)
    mov.l   r2, @(8, r0)
    mov.l   r3, @(12, r0)
    mov.l   r4, @(16, r0)
    mov.l   r5, @(20, r0)
    mov.l   r6, @(24, r0)
    mov.l   r7, @(28, r0)
    mov.l   r8, @(32, r0)
    mov.l   r9, @(36, r0)
    mov.l   r10, @(40, r0)
    mov.l   r11, @(44, r0)
    mov.l   r12, @(48, r0)
    mov.l   r13, @(52, r0)
    mov.l   r14, @(56, r0)
    mov.l   r15, @(60, r0)
    stc     r7_bank, r1
    mov.l   r1, @r0
    add     #64, r0                     ! &MACH (word 23)
    sts     mach, r1
    mov.l   r1, @r0
    sts     macl, r1
    mov.l   r1, @(4, r0)
    stc     gbr, r1
    mov.l   r1, @(8, r0)
    sts     pr, r1
    mov.l   r1, @(12, r0)
    sts     fpul, r1
    mov.l   r1, @(16, r0)
    sts     fpscr, r1
    mov.l   r1, @(20, r0)
    mov     #0, r1
    lds     r1, fpscr                   ! FR = SZ = PR = 0 for the bank stores
    mov     r0, r1
    add     #127, r1
    add     #37, r1                     ! record + 256
    frchg
    fmov.s  fr15, @-r1
    fmov.s  fr14, @-r1
    fmov.s  fr13, @-r1
    fmov.s  fr12, @-r1
    fmov.s  fr11, @-r1
    fmov.s  fr10, @-r1
    fmov.s  fr9, @-r1
    fmov.s  fr8, @-r1
    fmov.s  fr7, @-r1
    fmov.s  fr6, @-r1
    fmov.s  fr5, @-r1
    fmov.s  fr4, @-r1
    fmov.s  fr3, @-r1
    fmov.s  fr2, @-r1
    fmov.s  fr1, @-r1
    fmov.s  fr0, @-r1
    frchg
    fmov.s  fr15, @-r1
    fmov.s  fr14, @-r1
    fmov.s  fr13, @-r1
    fmov.s  fr12, @-r1
    fmov.s  fr11, @-r1
    fmov.s  fr10, @-r1
    fmov.s  fr9, @-r1
    fmov.s  fr8, @-r1
    fmov.s  fr7, @-r1
    fmov.s  fr6, @-r1
    fmov.s  fr5, @-r1
    fmov.s  fr4, @-r1
    fmov.s  fr3, @-r1
    fmov.s  fr2, @-r1
    fmov.s  fr1, @-r1
    fmov.s  fr0, @-r1
    mov.l   AB_STATE, r13
    mov.l   AB_STACK, r15
    mov.l   AB_IDX, r1
    mov.l   @(16, r1), r5               ! the record
    mov.l   @(0, r13), r0
    mov.l   r0, @(4, r5)                ! exceptions taken
    mov     r13, r2
    add     #64, r2                     ! the handler's first record
    mov.l   @(4, r2), r0
    mov.l   r0, @(8, r5)                ! EXPEVT
    mov.l   @(8, r2), r0
    mov.l   r0, @(12, r5)               ! TRA
    mov.l   @(12, r2), r0
    mov.l   r0, @(16, r5)               ! TEA
    mov.l   @(16, r2), r0
    mov.l   r0, @(20, r5)               ! SPC
    mov.l   @(20, r2), r0
    mov.l   r0, @(24, r5)               ! SSR
    mov.l   AB_SCRLO, r1                 ! which scratch words changed
    mov     #0, r4
    mov     #0, r8
    mov     #-1, r9
    mov     #0, r14
    mov.l   AB_SCRN, r2
    mov.l   AB_PAT, r6
6:  mov     r4, r3
    shlr8   r3
    shll16  r3
    extu.b  r4, r0
    or      r0, r3
    add     r6, r3
    mov.l   @r1, r0
    cmp/eq  r0, r3
    bt      7f
    add     #1, r8
    cmp/pz  r9
    bt      7f
    mov     r4, r9
    mov     r0, r14
7:  add     #4, r1
    add     #1, r4
    cmp/eq  r2, r4
    bf      6b
    mov     r5, r0
    add     #116, r0
    mov.l   r8, @r0
    mov.l   r9, @(4, r0)
    mov.l   r14, @(8, r0)
    mov.l   AB_IDX, r1                   ! next run, next record
    mov.l   @r1, r2
    add     #1, r2
    mov.l   r2, @r1
    mov     #1, r0
    shll8   r0
    add     r0, r5
    mov.l   r5, @(16, r1)
    bra     al_loop
    nop
al_exit:
    mov.l   AB_STATE, r13
    mov.l   AB_STACK, r15
    mov.l   @(44, r13), r0
    lds     r0, pr
    rts
    nop
    .align 2
AB_IDX:    .long 0xACE10300
AB_STATE:  .long 0xACE10000
AB_STACK:  .long 0xACE11000
AB_SCRLO:  .long 0xACE30000
AB_SCRN:   .long 0x400
AB_PAT:    .long 0xC300C300

    .set    ASCR, 0xACE30800
alias_regs:                              ! passes 0..3, 16 words each (R0 loaded in RTE's slot)
    .long   0x40
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   ASCR + (\n - 8) * 0x40
    .endr
    .long   0x78
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   ASCR + (8 - \n) * 0x40
    .endr
                                         ! passes 2 and 3: random (seed 20261129); pass 3's
                                         ! r1-r6 are 0, 1, -1, 0x7FFFFFFF, 0x80000000, = r7
    .long   0x05FDF179, 0x6CC6BE18, 0xAC0504A5, 0x4BA71AB7, 0x28398F9F, 0xDAE85D09, 0xF6466D5F, 0x0B8E90E9
    .long   0x651011CB, 0x4E6980EE, 0xB822B63B, 0xC4E08E67, 0xD47A9A78, 0x28B58AB4, 0x31BFA6AF, 0xA02BFF2F
    .long   0x06D002DB, 0x00000000, 0x00000001, 0xFFFFFFFF, 0x7FFFFFFF, 0x80000000, 0x87A152F4, 0x87A152F4
    .long   0x83F614DC, 0x167DD69A, 0xC9374388, 0xE7FB3F46, 0xA434D6F9, 0xFDA536A3, 0x6CD44F91, 0x9D461576
alias_init:                              ! MACH, MACL, FPUL, FR0..15, XF0..15
    .long   0x11223344, 0x55667788, 0x99AABBCC
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   0x3F800000 + (\n << 19)
    .endr
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   0x40800000 + (\n << 19)
    .endr
/* Descriptors: list, runs (four per opcode), registers (4 x 64 bytes), FPSCR per pass,
 * FP state (MACH MACL FPUL FR0-15 XF0-15) and its stride per pass, where the opcode
 * runs, the SR it runs with (T = pass & 1 is added), GBR, PR. */
    .set    P2SLOT, 0xACE24000
    .set    P0SLOT, 0x0CE24000
alias_desc:
    .long   alias_list, (alias_end - alias_list) * 2, alias_regs, 0, 0, 0, 0
    .long   alias_init, 0, P2SLOT, 0x400000E0, 0xACE30820, 0xACE24100
fpu_desc:
    .long   fpu_list, (fpu_end - fpu_list) * 2, fpu_regs, 0, 0x00080000, 0x00100000, 0x00180000
    .long   alias_init, 0, P2SLOT, 0x400000E0, 0xACE30820, 0xACE24100
user_desc:                               ! the table through P0: RTE's slot loads R0 from it in user mode
    .long   alias_list, (alias_end - alias_list) * 2, user_regs - 0xA0000000, 0, 0, 0, 0
    .long   alias_init, 0, P0SLOT, 0x000000E0, 0x0CE30820, 0x0CE24100
fcnv_desc:
    .long   fcnv_list, (fcnv_end - fcnv_list) * 2, fpu_regs, 0, 0, 0, 0
    .long   fcnv_init, 140, P2SLOT, 0x400000E0, 0xACE30820, 0xACE24100
sbit_desc:                               ! SR.S = 1 at the start
    .long   sbit_list, (sbit_end - sbit_list) * 2, sbit_regs, 0, 0, 0, 0
    .long   alias_init, 0, P2SLOT, 0x400000E2, 0xACE30820, 0xACE24100
fpufr_desc:
    .long   fpu_list, (fpu_end - fpu_list) * 2, fpu_regs, 0x00200000, 0x00280000, 0x00300000, 0x00380000
    .long   alias_init, 0, P2SLOT, 0x400000E0, 0xACE30820, 0xACE24100
fpudn_desc:
    .long   fpu_list, (fpu_end - fpu_list) * 2, fpu_regs, 0, 0x00080000, 0x00040000, 0x000C0000
    .long   edge_init, 0, P2SLOT, 0x400000E0, 0xACE30820, 0xACE24100
nless_desc:
    .long   nless_list, (nless_end - nless_list) * 2, sbit_regs, 0, 0, 0, 0
    .long   alias_init, 0, P2SLOT, 0x400000E2, 0xACE30820, 0xACE24100
fimac_desc:
    .long   fimac_list, (fimac_end - fimac_list) * 2, fpu_regs, 0, 0x00040001, 0x00200000, 0
    .long   fcnv_init, 140, P2SLOT, 0x400000E0, 0xACE30820, 0xACE24100
fptiny_desc:
    .long   fpu_list, (fpu_end - fpu_list) * 2, fpu_regs, 0, 0x00040000, 0x00000001, 0x00040001
    .long   tiny_init, 0, P2SLOT, 0x400000E0, 0xACE30820, 0xACE24100
    .set    ASCR0, 0x0CE30800
user_regs:                               ! sw_alias's pointer passes through P0, twice
    .rept 2
    .long   0x40
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   ASCR0 + (\n - 8) * 0x40
    .endr
    .long   0x78
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   ASCR0 + (8 - \n) * 0x40
    .endr
    .endr
fpu_regs:                                ! passes 0 and 1's registers, twice
    .rept 2
    .long   0x40
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   ASCR + (\n - 8) * 0x40
    .endr
    .long   0x78
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    .long   ASCR + (8 - \n) * 0x40
    .endr
    .endr
alias_list:
    .incbin "alias_ops.bin"
alias_end:
    .align 2
fcnv_init:                               ! four FP states (seed 20261130): MACH MACL FPUL FR0-15 XF0-15
    .long   0x11223344, 0x55667788, 0xB94AC283, 0xB7AA889E, 0xBCFE5821, 0x385CE246, 0xC45E2689
    .long   0xC4D1CB30, 0xC195AF56, 0x45003199, 0xBA0CA147, 0xC2D31692, 0xBAABD39E, 0xC173F89B
    .long   0xBD21E95D, 0x43EB2B3C, 0xBF491FF2, 0xC603460C, 0x3A32A372, 0xBC19DD10, 0x386DD2AB
    .long   0xBA199C98, 0x438BDCC6, 0x4579EEE6, 0xC367A6BE, 0xC05A052D, 0xBBA32CBF, 0xB97EEA38
    .long   0x40FD8B2C, 0xC1A30026, 0x3FA96B55, 0xB92459EC, 0x455DEC7E, 0x37C65647, 0x3F99F1FD
    .long   0x11223344, 0x55667788, 0x42174C8D, 0xBF13271E, 0xC18D3522, 0xBD9DABA2, 0x3759EDE0
    .long   0xC388169B, 0xC33355D4, 0x40D0FF3E, 0x3B1B179C, 0xBE78FCAF, 0x44517431, 0x38425C5A
    .long   0x4560D2A4, 0x3986CD9A, 0xC31E4144, 0x3C9F112D, 0x37374BDD, 0xBB75997C, 0x42238AB2
    .long   0xBABEE48C, 0x4153E5A2, 0x433753B2, 0xBE7E3B88, 0x412EC68A, 0x3D0A7077, 0xBEC7FA9C
    .long   0x41B66105, 0xC1B5AA0E, 0xBD294A2C, 0xBDC85701, 0x3E495A3D, 0x3BE4BE70, 0x3FC0AC83
    .long   0x11223344, 0x55667788, 0x383D2FBF, 0xBCF558B4, 0xB92C25EB, 0xBA3B3D96, 0xBC99846A
    .long   0x3BA9B9C2, 0xBF27E92B, 0x3B4E476A, 0xC2E91AC6, 0xC368D4F1, 0x3A1B95F7, 0xC59AB63F
    .long   0xBE87F062, 0x3C085077, 0xBE196470, 0x399D463E, 0x4148D23D, 0x3A77CD32, 0x3EC85643
    .long   0x426EBFAD, 0xBB3F612D, 0xBDF6E0C3, 0x3FB20796, 0xB7E9CF06, 0x43C7AC6E, 0x3C44874F
    .long   0x3FEB3319, 0xBED189BA, 0xB7369C16, 0x4028D43F, 0xBD695A85, 0xBCF6E8DD, 0x3B96FAE6
    .long   0x11223344, 0x55667788, 0xB999AFE0, 0xC485ABC0, 0x4126611E, 0x3CE84C54, 0x3885AF0B
    .long   0xBEB0CAD5, 0xC12B3A05, 0xBF2B3AF9, 0x44C97124, 0x44649611, 0x3F33ED67, 0x4354CF20
    .long   0x441EF522, 0x3C810947, 0xC230738B, 0x3EC12F1B, 0xB9D15217, 0xBA2603DC, 0x3B6674D2
    .long   0x43A54522, 0xBA7C89C6, 0x3B53E657, 0x3ABC5D78, 0xC267591D, 0xB796348F, 0x39045AE2
    .long   0xB7B9BF32, 0xC63B556D, 0x4267165D, 0x3F8B7A3E, 0xBE13B5D8, 0x4501979E, 0xBB072776
sbit_regs:                               ! four random states (seed 20261201)
    .long   0x244ECECA, 0xE71B9592, 0xF79A7FFC, 0x3FCB4B70, 0x261DB1D4, 0x3BCE14AB, 0x3172F442, 0x2A438F2A
    .long   0xFE53B312, 0xFF3F3F8C, 0x114D9FCE, 0xE427F474, 0xEDC5FE85, 0x15D25341, 0x3AC5C727, 0x23EB7164
    .long   0x52800E04, 0xF4A3CC30, 0xE2F93909, 0x09C9C31A, 0xD3E1EC74, 0x74406663, 0xD76FD970, 0x2CC9D354
    .long   0x9FF35AB3, 0xA946A04E, 0x18C1C02B, 0x4DFC3C3B, 0xC835698D, 0x2A162B8D, 0xDC3FE287, 0x89FB1806
    .long   0x9B04393E, 0x8E822F9A, 0xF5301958, 0xA5EA88F7, 0x5455EB3A, 0x9903F4CB, 0x8D8960A3, 0xD755DF98
    .long   0xD7A878C1, 0xB802C47F, 0x408287B0, 0x65304A98, 0xEBD65788, 0x77925B84, 0x9CFCE8D0, 0x9476C36E
    .long   0x960E55CE, 0x1B1BA5B4, 0x82DAB138, 0x5D5428B3, 0x8CEF8130, 0x70AAEECB, 0x070C58D8, 0xB8CB8842
    .long   0xBB156634, 0x4408F08B, 0x4FC06B38, 0xF49456E1, 0xDD288687, 0x2E89E9F2, 0xE38B01E7, 0x6C903F6B
sbit_list:                               ! 0x0nm8, m = 4..15
    .set    sop, 0
    .rept   16
    .set    sm, 4
    .rept   12
    .short  0x0008 + (sop << 8) + (sm << 4)
    .set    sm, sm + 1
    .endr
    .set    sop, sop + 1
    .endr
sbit_end:
    .align 2
edge_init:                               ! MACH MACL FPUL, FR0-15, XF0-15: denormals and edges,
    .long   0x11223344, 0x55667788, 0x80000001   ! as singles and as doubles (DR = FR2n:FR2n+1)
    .long   0x00000001, 0x3F800000, 0x80400000, 0x00000000, 0x00080000, 0x00000001, 0x7F7FFFFF, 0xFFFFFFFF
    .long   0x00800000, 0x00000000, 0x80000000, 0x00000000, 0x7F800000, 0x00000000, 0x00100000, 0x00000000
    .long   0x007FFFFF, 0x3F000000, 0x80000001, 0x00000000, 0x000FFFFF, 0xFFFFFFFF, 0x40000000, 0x00000000
    .long   0x7FBFFFFF, 0x00000000, 0xC0400000, 0x00000000, 0x00400000, 0x00400000, 0x34000000, 0x00000001
nless_list:                              ! CLRT SETT CLRMAC LDTLB CLRS SETS NOP DIV0U RTS, every n
    .set    sop, 0
    .rept   16
    .short  0x0008 + (sop << 8), 0x0018 + (sop << 8), 0x0028 + (sop << 8), 0x0038 + (sop << 8)
    .short  0x0048 + (sop << 8), 0x0058 + (sop << 8), 0x0009 + (sop << 8), 0x0019 + (sop << 8)
    .short  0x000B + (sop << 8)
    .set    sop, sop + 1
    .endr
nless_end:
    .align 2
fimac_list:                              ! 0xFnmF
    .set    fop, 0xF00F
    .rept   256
    .short  fop
    .set    fop, fop + 0x10
    .endr
fimac_end:
    .align 2
tiny_init:                               ! MACH MACL FPUL, FR0-15, XF0-15: powers of two from 2^-40 down
    .long   0x11223344, 0x55667788, 0x00000003
    .long   0x1C800000, 0x9C800000, 0x21800000, 0x3F800000, 0x20000000, 0x1CC00000, 0x7FBFFFFF, 0x1F800000
    .long   0x9A000000, 0x17800000, 0x00000000, 0x2B800000, 0x00400000, 0x1E800000, 0x9E800000, 0x0D800000
    .long   0x1C800000, 0x21800000, 0x9C800000, 0x7FBFFFFF, 0x1F800000, 0x1E800000, 0x3F800000, 0x1C800000
    .long   0x21000000, 0xA0800000, 0x00000000, 0x22800000, 0x12800000, 0x00000000, 0x23800000, 0xA3800000
fcnv_list:                               ! FCNVSD, FCNVDS, FIPR for every n
    .set    fop, 0
    .rept   16
    .short  0xF0AD + (fop << 8), 0xF0BD + (fop << 8), 0xF0ED + (fop << 8)
    .set    fop, fop + 1
    .endr
fcnv_end:
    .align 2
fpu_list:
    .set    fop, 0xF000
    .rept   4096
    .short  fop
    .set    fop, fop + 1
    .endr
fpu_end:
    .align 2
