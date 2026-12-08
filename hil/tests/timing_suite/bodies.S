! timing_suite: the trampoline that runs a kernel between the two performance counters,
! and the instruction sequences ("bodies") the kernels are built from. main.c copies a
! body R times into a loop in RAM; see there for the method.
!
! A body may use r0-r7, fr0-fr15, T, MACH/MACL, PR and GBR freely. r8 (loop count), r11
! (saved PR) and r12 (loop address) belong to the kernel; r9 and r10 point at two data
! lines in the operand cache (or wherever the scenario says), and GBR = r9. On entry to
! each loop pass T = 0 (the loop ends in DT; BT). Branches inside a body must stay
! inside it. No .align inside a body: copies land at either alignment.

    .text
    .align 5
    .globl _ts_run
! void ts_run(struct ctx *c):
!   0 kernel, 4 loop, 8 n, 12 r9, 16 r10, 20 pmcr1 mode, 24 pmcr2 mode, 28 fpscr,
!   32 r0..r7, 64 xf0..xf15, 128 fr0..fr15
_ts_run:
    mov.l   r8,@-r15
    mov.l   r9,@-r15
    mov.l   r10,@-r15
    mov.l   r11,@-r15
    mov.l   r12,@-r15
    mov.l   r13,@-r15
    mov.l   r14,@-r15
    sts.l   pr,@-r15
    stc.l   gbr,@-r15
    sts.l   fpscr,@-r15
    fmov.s  fr12,@-r15
    fmov.s  fr13,@-r15
    fmov.s  fr14,@-r15
    fmov.s  fr15,@-r15
    mov     r4,r14
    mov     r4,r1
    add     #64,r1
    frchg
    .irp    i, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    fmov.s  @r1+,fr\i
    .endr
    frchg
    .irp    i, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    fmov.s  @r1+,fr\i
    .endr
    mov.l   @(28,r14),r1
    lds     r1,fpscr
    mov.l   @(4,r14),r12
    mov.l   @(8,r14),r8
    mov.l   @(12,r14),r9
    mov.l   @(16,r14),r10
    ldc     r9,gbr
    mov.l   .Lpmcr,r13
    mov.l   @(20,r14),r1
    mov.l   @(24,r14),r2
    mov.w   .Lclr,r3
    mov     r2,r0
    mov.w   r1,@r13             ! stop both
    mov.w   r0,@(4,r13)
    mov     r1,r0
    or      r3,r0
    mov.w   r0,@r13             ! clear both
    mov     r2,r0
    or      r3,r0
    mov.w   r0,@(4,r13)
    mov.w   .Lrun,r3
    or      r3,r1
    or      r3,r2
    mov     r2,r0
    mov.w   r1,@r13             ! start counter 1, then counter 2
    mov.w   r0,@(4,r13)
    mov.l   @r14,r13
    mov.l   @(32,r14),r0
    mov.l   @(36,r14),r1
    mov.l   @(40,r14),r2
    mov.l   @(44,r14),r3
    mov.l   @(48,r14),r4
    mov.l   @(52,r14),r5
    mov.l   @(56,r14),r6
    mov.l   @(60,r14),r7
    jsr     @r13
    nop
    mov.l   .Lpmcr,r13
    mov.l   @(20,r14),r1
    mov.l   @(24,r14),r0
    mov.w   r1,@r13             ! stop counter 1, then counter 2
    mov.w   r0,@(4,r13)
    fmov.s  @r15+,fr15
    fmov.s  @r15+,fr14
    fmov.s  @r15+,fr13
    fmov.s  @r15+,fr12
    lds.l   @r15+,fpscr
    ldc.l   @r15+,gbr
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
.Lpmcr: .long   0xFF000084
.Lclr:  .word   0x2000
.Lrun:  .word   0xC000

! ----- scenario descriptors ---------------------------------------------------------
! flags: 1 = set QACR0/1 to RAM (store queue scenarios), 2 = FPSCR.PR = 1 with doubles in
! the FPU registers, 4 = a walk through memory (no cold-code runs), 8 = varied FPU values,
! 16 = varied integer values, 32 to 512 = a private exception handler (see e_*), 1024 = FPSCR enables division by zero
! and FR0 = 0, 2048 = P1 writes through, 4096 = QACR0/1 to area 4 (the TA),
! 8192 = the kernel runs from P2, with no instruction cache
    .macro SC name, reps=32, n=256, flags=0, r9=0, r10=0
    .pushsection .rodata.ts_names,"a"
ts_n_\name: .asciz "\name"
    .popsection
    .pushsection .data.ts_desc,"aw"
    .long   ts_n_\name, ts_s_\name, ts_e_\name, \reps, \n, \flags, \r9, \r10
    .popsection
ts_s_\name:
    .endm
    .macro ES name
ts_e_\name:
    .endm

    .pushsection .data.ts_desc,"aw"
    .align  2
    .globl  _ts_desc_begin
_ts_desc_begin:
    .popsection

! ----- calibration ------------------------------------------------------------------
SC empty
ES empty
SC empty_n1024, 32, 1024
ES empty_n1024

! ----- single instructions: alone, before a NOP, after a NOP ------------------------
! One macro per instruction. Registers: r1 (and fr0) are sources that never change;
! r2, r3 (fr1..fr3) are destinations.
    .macro I_nop
    nop
    .endm
    .macro I_mov
    mov     r1,r2
    .endm
    .macro I_movi
    mov     #1,r2
    .endm
    .macro I_mova
    .word   0xC700              ! mova @(0,pc),r0
    .endm
    .macro I_add
    add     r1,r2
    .endm
    .macro I_addi
    add     #1,r2
    .endm
    .macro I_addc
    addc    r1,r2
    .endm
    .macro I_addv
    addv    r1,r2
    .endm
    .macro I_sub
    sub     r1,r2
    .endm
    .macro I_subc
    subc    r1,r2
    .endm
    .macro I_neg
    neg     r1,r2
    .endm
    .macro I_negc
    negc    r1,r2
    .endm
    .macro I_and
    and     r1,r2
    .endm
    .macro I_andi
    and     #1,r0
    .endm
    .macro I_or
    or      r1,r2
    .endm
    .macro I_xor
    xor     r1,r2
    .endm
    .macro I_not
    not     r1,r2
    .endm
    .macro I_extub
    extu.b  r1,r2
    .endm
    .macro I_extsw
    exts.w  r1,r2
    .endm
    .macro I_swapb
    swap.b  r1,r2
    .endm
    .macro I_swapw
    swap.w  r1,r2
    .endm
    .macro I_xtrct
    xtrct   r1,r2
    .endm
    .macro I_cmpeq
    cmp/eq  r1,r2
    .endm
    .macro I_cmpgt
    cmp/gt  r1,r2
    .endm
    .macro I_cmphs
    cmp/hs  r1,r2
    .endm
    .macro I_cmppl
    cmp/pl  r2
    .endm
    .macro I_cmpstr
    cmp/str r1,r2
    .endm
    .macro I_cmpeqi
    cmp/eq  #1,r0
    .endm
    .macro I_tst
    tst     r1,r2
    .endm
    .macro I_tsti
    tst     #1,r0
    .endm
    .macro I_shll
    shll    r2
    .endm
    .macro I_shlr
    shlr    r2
    .endm
    .macro I_shar
    shar    r2
    .endm
    .macro I_shll2
    shll2   r2
    .endm
    .macro I_shll8
    shll8   r2
    .endm
    .macro I_shll16
    shll16  r2
    .endm
    .macro I_rotl
    rotl    r2
    .endm
    .macro I_rotcl
    rotcl   r2
    .endm
    .macro I_shad
    shad    r1,r2
    .endm
    .macro I_shld
    shld    r1,r2
    .endm
    .macro I_dt
    dt      r2
    .endm
    .macro I_movt
    movt    r2
    .endm
    .macro I_div0u
    div0u
    .endm
    .macro I_div0s
    div0s   r1,r2
    .endm
    .macro I_div1
    div1    r1,r2
    .endm
    .macro I_clrt
    clrt
    .endm
    .macro I_sett
    sett
    .endm
    .macro I_clrs
    clrs
    .endm
    .macro I_sets
    sets
    .endm
    .macro I_clrmac
    clrmac
    .endm
    .macro I_mull
    mul.l   r1,r2
    .endm
    .macro I_mulsw
    muls.w  r1,r2
    .endm
    .macro I_muluw
    mulu.w  r1,r2
    .endm
    .macro I_dmulu
    dmulu.l r1,r2
    .endm
    .macro I_dmuls
    dmuls.l r1,r2
    .endm
    .macro I_stsmacl
    sts     macl,r2
    .endm
    .macro I_stsmach
    sts     mach,r2
    .endm
    .macro I_ldsmacl
    lds     r1,macl
    .endm
    .macro I_stspr
    sts     pr,r2
    .endm
    .macro I_ldspr
    lds     r1,pr
    .endm
    .macro I_stcgbr
    stc     gbr,r2
    .endm
    .macro I_ldcgbr
    ldc     r9,gbr
    .endm
    .macro I_stcvbr
    stc     vbr,r2
    .endm
    .macro I_stcsr
    stc     sr,r2
    .endm
    .macro I_stcssr
    stc     ssr,r2
    .endm
    .macro I_stcsgr
    stc     sgr,r2
    .endm
    .macro I_stcdbr
    stc     dbr,r2
    .endm
    .macro I_stcbank
    stc     r1_bank,r2
    .endm
    .macro I_ldcssr
    ldc     r1,ssr
    .endm
    .macro I_ldcspc
    ldc     r1,spc
    .endm
    .macro I_ldcbank
    ldc     r1,r2_bank
    .endm
    .macro I_stsfpscr
    sts     fpscr,r2
    .endm
    .macro I_stsfpul
    sts     fpul,r2
    .endm
    .macro I_ldsfpul
    lds     r1,fpul
    .endm
    ! loads and stores (an operand-cache hit each)
    .macro I_ldl
    mov.l   @r9,r2
    .endm
    .macro I_ldw
    mov.w   @r9,r2
    .endm
    .macro I_ldb
    mov.b   @r9,r2
    .endm
    .macro I_lddisp
    mov.l   @(4,r9),r2
    .endm
    .macro I_ldr0
    mov.l   @(r0,r9),r2
    .endm
    .macro I_ldgbr
    mov.l   @(4,gbr),r0
    .endm
    .macro I_ldpc
    .word   0xD200              ! mov.l @(0,pc),r2: the kernel's own code as data
    .endm
    .macro I_ldwpc
    .word   0x9200              ! mov.w @(0,pc),r2
    .endm
    .macro I_stl
    mov.l   r1,@r10
    .endm
    .macro I_stw
    mov.w   r1,@r10
    .endm
    .macro I_stb
    mov.b   r1,@r10
    .endm
    .macro I_stdisp
    mov.l   r1,@(4,r10)
    .endm
    .macro I_str0
    mov.l   r1,@(r0,r10)
    .endm
    .macro I_stgbr
    mov.l   r0,@(8,gbr)
    .endm
    .macro I_pref
    pref    @r9
    .endm
    .macro I_ocbwb
    ocbwb   @r9
    .endm
    .macro I_movca
    movca.l r0,@r10
    .endm
    .macro I_tas
    tas.b   @r10
    .endm
    .macro I_andb
    and.b   #0xFF,@(r0,gbr)
    .endm
    .macro I_orb
    or.b    #0,@(r0,gbr)
    .endm
    .macro I_tstb
    tst.b   #1,@(r0,gbr)
    .endm
    ! branches that go to the next instruction
    .macro I_bt_nt
    bt      1f
1:
    .endm
    .macro I_bf_tk
    bf      1f
1:
    .endm
    ! FPU, single precision
    .macro I_fmov
    fmov    fr0,fr1
    .endm
    .macro I_fld
    fmov.s  @r9,fr1
    .endm
    .macro I_fldr0
    fmov.s  @(r0,r9),fr1
    .endm
    .macro I_fst
    fmov.s  fr0,@r10
    .endm
    .macro I_fldi0
    fldi0   fr1
    .endm
    .macro I_fldi1
    fldi1   fr1
    .endm
    .macro I_flds
    flds    fr0,fpul
    .endm
    .macro I_fsts
    fsts    fpul,fr1
    .endm
    .macro I_fabs
    fabs    fr1
    .endm
    .macro I_fneg
    fneg    fr1
    .endm
    .macro I_fadd
    fadd    fr0,fr1
    .endm
    .macro I_fsub
    fsub    fr0,fr1
    .endm
    .macro I_fmul
    fmul    fr0,fr1
    .endm
    .macro I_fdiv
    fdiv    fr0,fr1
    .endm
    .macro I_fsqrt
    fsqrt   fr1
    .endm
    .macro I_fcmpeq
    fcmp/eq fr0,fr1
    .endm
    .macro I_fcmpgt
    fcmp/gt fr0,fr1
    .endm
    .macro I_float
    float   fpul,fr1
    .endm
    .macro I_ftrc
    ftrc    fr0,fpul
    .endm
    .macro I_fmac
    fmac    fr0,fr2,fr1
    .endm
    .macro I_fipr
    fipr    fv4,fv0
    .endm
    .macro I_ftrv
    ftrv    xmtrx,fv0
    .endm
    .macro I_fsca
    fsca    fpul,dr2
    .endm
    .macro I_fsrra
    fsrra   fr1
    .endm
    ! FPU, double precision (flag 2)
    .macro I_dmov
    fmov    dr0,dr2
    .endm
    .macro I_dadd
    fadd    dr0,dr2
    .endm
    .macro I_dsub
    fsub    dr0,dr2
    .endm
    .macro I_dmul
    fmul    dr0,dr2
    .endm
    .macro I_ddiv
    fdiv    dr0,dr2
    .endm
    .macro I_dsqrt
    fsqrt   dr2
    .endm
    .macro I_dcmpeq
    fcmp/eq dr0,dr2
    .endm
    .macro I_dcmpgt
    fcmp/gt dr0,dr2
    .endm
    .macro I_dfloat
    float   fpul,dr2
    .endm
    .macro I_dftrc
    ftrc    dr0,fpul
    .endm
    .macro I_dcnvds
    fcnvds  dr0,fpul
    .endm
    .macro I_dabs
    fabs    dr2
    .endm
    .macro I_dneg
    fneg    dr2
    .endm

    .macro TRIPLE s, flags=0
    SC s_\s, 32, 256, \flags
    I_\s
    ES s_\s
    SC sn_\s, 32, 256, \flags
    I_\s
    nop
    ES sn_\s
    SC ns_\s, 32, 256, \flags
    nop
    I_\s
    ES ns_\s
    .endm

    .irp s, nop,mov,movi,mova,add,addi,addc,addv,sub,subc,neg,negc,and,andi,or,xor,not
    TRIPLE \s
    .endr
    .irp s, extub,extsw,swapb,swapw,xtrct,cmpeq,cmpgt,cmphs,cmppl,cmpstr,cmpeqi,tst,tsti
    TRIPLE \s
    .endr
    .irp s, shll,shlr,shar,shll2,shll8,shll16,rotl,rotcl,shad,shld,dt,movt,div0u,div0s,div1
    TRIPLE \s
    .endr
    .irp s, clrt,sett,clrs,sets,clrmac,mull,mulsw,muluw,dmulu,dmuls,stsmacl,stsmach,ldsmacl
    TRIPLE \s
    .endr
    .irp s, stspr,ldspr,stcgbr,ldcgbr,stcvbr,stcsr,stcssr,stcsgr,stcdbr,stcbank,ldcssr,ldcspc,ldcbank
    TRIPLE \s
    .endr
    .irp s, stsfpscr,stsfpul,ldsfpul,ldl,ldw,ldb,lddisp,ldr0,ldgbr,ldpc,ldwpc,stl,stw,stb,stdisp,str0,stgbr
    TRIPLE \s
    .endr
    .irp s, pref,ocbwb,movca,tas,andb,orb,tstb,bt_nt,bf_tk
    TRIPLE \s
    .endr
    .irp s, fmov,fld,fldr0,fst,fldi0,fldi1,flds,fsts,fabs,fneg,fadd,fsub,fmul,fdiv,fsqrt
    TRIPLE \s
    .endr
    .irp s, fcmpeq,fcmpgt,float,ftrc,fmac,fipr,ftrv,fsca,fsrra
    TRIPLE \s
    .endr
    .irp s, dmov,dadd,dsub,dmul,ddiv,dsqrt,dcmpeq,dcmpgt,dfloat,dftrc,dcnvds,dabs,dneg
    TRIPLE \s, 2
    .endr

! ----- the group matrix: every group before every group, no shared registers ---------
    .macro A_mt
    mov     r1,r2
    .endm
    .macro A_ex
    add     r1,r2
    .endm
    .macro A_br
    bt      1f
1:
    .endm
    .macro A_ls
    mov.l   @r9,r3
    .endm
    .macro A_fe
    fadd    fr0,fr1
    .endm
    .macro A_co
    stc     gbr,r3
    .endm
    .macro B_mt
    mov     r5,r6
    .endm
    .macro B_ex
    add     r5,r6
    .endm
    .macro B_br
    bt      1f
1:
    .endm
    .macro B_ls
    mov.l   @r10,r7
    .endm
    .macro B_fe
    fadd    fr4,fr5
    .endm
    .macro B_co
    stc     gbr,r7
    .endm
    .irp a, mt,ex,br,ls,fe,co
    .irp b, mt,ex,br,ls,fe,co
    SC g_\a\()_\b
    A_\a
    B_\b
    ES g_\a\()_\b
    .endr
    .endr

! ----- dependencies and latencies ----------------------------------------------------
SC d_mov_add
    mov     r1,r2
    add     r2,r3
ES d_mov_add
SC d_add_add
    add     r1,r2
    add     r2,r3
ES d_add_add
SC d_add_mov
    add     r1,r2
    mov     r2,r3
ES d_add_mov
SC d_add_cmp
    add     r1,r2
    cmp/eq  r2,r3
ES d_add_cmp
SC d_movi_add
    mov     #1,r2
    add     r2,r3
ES d_movi_add
SC d_cmp_bt
    cmp/gt  r1,r1
    bt      1f
1:
ES d_cmp_bt
SC d_cmp_bf
    cmp/gt  r1,r1
    bf      1f
1:
ES d_cmp_bf
SC d_cmp_nop_bf
    cmp/gt  r1,r1
    nop
    bf      1f
1:
ES d_cmp_nop_bf
SC d_tst_movt
    tst     r1,r1
    movt    r2
ES d_tst_movt
SC d_sett_addc
    sett
    addc    r1,r2
ES d_sett_addc
SC d_ld_add
    mov.l   @r9,r1
    add     r1,r2
ES d_ld_add
SC d_ld_nop_add
    mov.l   @r9,r1
    nop
    add     r1,r2
ES d_ld_nop_add
SC d_ld_nop2_add
    mov.l   @r9,r1
    nop
    nop
    add     r1,r2
ES d_ld_nop2_add
SC d_ld_nop3_add
    mov.l   @r9,r1
    nop
    nop
    nop
    add     r1,r2
ES d_ld_nop3_add
SC d_ld_mov
    mov.l   @r9,r1
    mov     r1,r2
ES d_ld_mov
SC d_ld_st
    mov.l   @r9,r1
    mov.l   r1,@r10
ES d_ld_st
SC d_ld_chase
    mov.l   @r9,r9
ES d_ld_chase
SC d_ld_ldaddr
    mov.l   @r9,r1
    mov.l   @r1,r2
ES d_ld_ldaddr
SC d_add_ldaddr
    add     #0,r9
    mov.l   @r9,r1
ES d_add_ldaddr
SC d_add_stdata
    add     r1,r2
    mov.l   r2,@r10
ES d_add_stdata
SC d_add_staddr
    add     #0,r10
    mov.l   r2,@r10
ES d_add_staddr
SC d_st_ld
    mov.l   r2,@r10
    mov.l   @r10,r3
ES d_st_ld
SC d_ldinc
    mov.l   @r9+,r2
    add     #-4,r9
ES d_ldinc
SC d_stdec
    mov.l   r2,@-r10
    add     #4,r10
ES d_stdec
SC d_ldinc_use
    mov.l   @r9+,r2
    mov.l   @r9,r3
    add     #-4,r9
ES d_ldinc_use
SC d_mull_sts
    mul.l   r1,r2
    sts     macl,r3
ES d_mull_sts
SC d_mull_sts_add
    mul.l   r1,r2
    sts     macl,r3
    add     r3,r4
ES d_mull_sts_add
SC d_shad_add
    shad    r1,r2
    add     r2,r3
ES d_shad_add
SC d_lds_float
    lds     r1,fpul
    float   fpul,fr1
ES d_lds_float
SC d_ftrc_sts
    ftrc    fr0,fpul
    sts     fpul,r2
ES d_ftrc_sts
SC d_ftrc_sts_add
    ftrc    fr0,fpul
    sts     fpul,r2
    add     r2,r3
ES d_ftrc_sts_add
SC d_fadd_fadd
    fadd    fr0,fr1
    fadd    fr1,fr2
ES d_fadd_fadd
SC i_fadd_fadd
    fadd    fr0,fr1
    fadd    fr0,fr2
ES i_fadd_fadd
SC i_fadd3
    fadd    fr0,fr1
    fadd    fr0,fr2
    fadd    fr0,fr3
ES i_fadd3
SC i_fadd4
    fadd    fr0,fr1
    fadd    fr0,fr2
    fadd    fr0,fr3
    fadd    fr0,fr4
ES i_fadd4
SC i_fmul3
    fmul    fr0,fr1
    fmul    fr0,fr2
    fmul    fr0,fr3
ES i_fmul3
SC i_fmac3
    fmac    fr0,fr5,fr1
    fmac    fr0,fr5,fr2
    fmac    fr0,fr5,fr3
ES i_fmac3
SC i_fdiv2
    fdiv    fr0,fr1
    fdiv    fr0,fr2
ES i_fdiv2
SC i_fsqrt2
    fsqrt   fr1
    fsqrt   fr2
ES i_fsqrt2
SC d_fadd_fmov
    fadd    fr0,fr1
    fmov    fr1,fr2
ES d_fadd_fmov
SC d_fadd_fst
    fadd    fr0,fr1
    fmov.s  fr1,@r10
ES d_fadd_fst
SC d_fld_fadd
    fmov.s  @r9,fr1
    fadd    fr1,fr2
ES d_fld_fadd
SC d_fmov_fadd
    fmov    fr0,fr1
    fadd    fr1,fr2
ES d_fmov_fadd
SC d_fmul_fadd
    fmul    fr0,fr1
    fadd    fr1,fr2
ES d_fmul_fadd
SC d_fcmp_bt
    fcmp/gt fr0,fr0
    bt      1f
1:
ES d_fcmp_bt
SC d_fcmp_nop_bt
    fcmp/gt fr0,fr0
    nop
    bt      1f
1:
ES d_fcmp_nop_bt
! what goes on while a divide is in progress
SC x_add8, 16
    .rept   4
    add     r1,r2
    add     r1,r3
    .endr
ES x_add8
SC x_fdiv_add8, 16
    fdiv    fr0,fr1
    .rept   4
    add     r1,r2
    add     r1,r3
    .endr
ES x_fdiv_add8
SC x_fdiv_add16, 16
    fdiv    fr0,fr1
    .rept   8
    add     r1,r2
    add     r1,r3
    .endr
ES x_fdiv_add16
SC x_fdiv_fadd, 16
    fdiv    fr0,fr1
    fadd    fr0,fr2
ES x_fdiv_fadd
SC x_fdiv_fmov, 16
    fdiv    fr0,fr1
    fmov    fr0,fr2
ES x_fdiv_fmov
SC x_fdiv_use, 16
    fdiv    fr0,fr1
    fadd    fr1,fr2
ES x_fdiv_use
SC x_ddiv_add16, 16, 256, 2
    fdiv    dr0,dr2
    .rept   8
    add     r1,r2
    add     r1,r3
    .endr
ES x_ddiv_add16
SC i_dadd2, 32, 256, 2
    fadd    dr0,dr2
    fadd    dr0,dr4
ES i_dadd2
SC i_dmul2, 32, 256, 2
    fmul    dr0,dr2
    fmul    dr0,dr4
ES i_dmul2
SC d_dcnv, 32, 256, 2
    fcnvds  dr0,fpul
    fcnvsd  fpul,dr2
ES d_dcnv
SC d_frchg2
    frchg
    frchg
ES d_frchg2
SC d_fschg2
    fschg
    fschg
ES d_fschg2
SC d_fpscr
    sts     fpscr,r2
    lds     r2,fpscr
ES d_fpscr
SC d_fpscr_fadd
    sts     fpscr,r2
    lds     r2,fpscr
    fadd    fr0,fr1
ES d_fpscr_fadd

! ----- branches ----------------------------------------------------------------------
SC b_bra
    bra     1f
    nop
1:
ES b_bra
SC b_bra_add
    bra     1f
    add     r1,r2
1:
ES b_bra_add
SC b_bra_skip
    bra     1f
    nop
    nop
    nop
1:
ES b_bra_skip
SC b_bf_skip
    bf      1f
    nop
1:
ES b_bf_skip
SC b_bfs_tk
    bf/s    1f
    nop
1:
ES b_bfs_tk
SC b_bfs_tk_add
    bf/s    1f
    add     r1,r2
1:
ES b_bfs_tk_add
SC b_bts_nt
    bt/s    1f
    nop
1:
ES b_bts_nt
SC b_braf
    braf    r0
    nop
ES b_braf
SC b_bsr
    bsr     1f
    nop
1:
ES b_bsr
SC b_bsrf
    bsrf    r0
    nop
ES b_bsrf
SC b_jmp
    bsr     1f
    nop
1:  sts     pr,r1
    add     #8,r1
    jmp     @r1
    nop
ES b_jmp
SC b_jmp_base
    bsr     1f
    nop
1:  sts     pr,r1
    add     #8,r1
    nop
    nop
ES b_jmp_base
SC b_jsr
    bsr     1f
    nop
1:  sts     pr,r1
    add     #8,r1
    jsr     @r1
    nop
ES b_jsr
SC b_call_ret
    bsr     2f
    nop
    bra     3f
    nop
2:  rts
    nop
3:
ES b_call_ret
SC b_add_bra
    add     r1,r2
    bra     1f
    nop
1:
ES b_add_bra
SC b_bra_bra
    bra     1f
    nop
1:  bra     2f
    nop
2:
ES b_bra_bra

! ----- memory ------------------------------------------------------------------------
    .globl  _ts_walk
SC m_ld_walk, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    add     #32,r9
ES m_ld_walk
SC m_ld_walk64, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    add     #64,r9
ES m_ld_walk64
SC m_ld_walk_off28, 8, 256, 4, _ts_walk
    mov.l   @(28,r9),r1
    add     #32,r9
ES m_ld_walk_off28
SC m_ld_walk_seq, 16, 256, 4, _ts_walk
    mov.l   @r9+,r1
ES m_ld_walk_seq
SC m_st_walk, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    add     #32,r9
ES m_st_walk
SC m_st_walk_seq, 16, 256, 4, _ts_walk
    mov.l   r1,@r9
    add     #4,r9
ES m_st_walk_seq
SC m_movca_walk, 8, 256, 4, _ts_walk
    movca.l r0,@r9
    add     #32,r9
ES m_movca_walk
SC m_pref_walk, 8, 256, 4, _ts_walk
    pref    @r9
    add     #32,r9
ES m_pref_walk
SC m_add_walk, 8, 256, 4, _ts_walk
    nop
    add     #32,r9
ES m_add_walk
SC m_ld_p2, 16, 256, 0, _ts_walk+0x20000000
    mov.l   @r9,r1
ES m_ld_p2
SC m_ld_p2_nop, 16, 256, 0, _ts_walk+0x20000000
    mov.l   @r9,r1
    nop
ES m_ld_p2_nop
SC m_st_p2, 16, 256, 0, 0, _ts_walk+0x20000000
    mov.l   r1,@r10
ES m_st_p2
SC m_ld_p2_walk, 8, 256, 4, _ts_walk+0x20000000
    mov.l   @r9,r1
    add     #32,r9
ES m_ld_p2_walk
SC m_ldb_p2, 16, 256, 0, _ts_walk+0x20000000
    mov.b   @r9,r1
ES m_ldb_p2
SC m_ld_rom, 16, 256, 0, 0xA0000000
    mov.l   @r9,r1
ES m_ld_rom
SC m_ld_holly, 16, 256, 0, 0xA05F8000
    mov.l   @r9,r1
ES m_ld_holly
SC m_ld_vram, 16, 256, 0, 0xA5400000
    mov.l   @r9,r1
ES m_ld_vram
SC m_st_vram, 16, 256, 0, 0, 0xA5400000
    mov.l   r1,@r10
ES m_st_vram
SC m_ld_vram64, 16, 256, 0, 0xA4400000
    mov.l   @r9,r1
ES m_ld_vram64
SC m_ld_onchip, 16, 256, 0, 0xFF000010
    mov.l   @r9,r1
ES m_ld_onchip
SC m_sq_fill, 8, 256, 1, 0, 0xE0D00000
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
    mov.l   r1,@(8,r10)
    mov.l   r1,@(12,r10)
    mov.l   r1,@(16,r10)
    mov.l   r1,@(20,r10)
    mov.l   r1,@(24,r10)
    mov.l   r1,@(28,r10)
ES m_sq_fill
SC m_sq_flush, 8, 256, 1, 0, 0xE0D00000
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
    mov.l   r1,@(8,r10)
    mov.l   r1,@(12,r10)
    mov.l   r1,@(16,r10)
    mov.l   r1,@(20,r10)
    mov.l   r1,@(24,r10)
    mov.l   r1,@(28,r10)
    pref    @r10
ES m_sq_flush
SC m_sq_pref, 8, 256, 1, 0, 0xE0D00000
    pref    @r10
ES m_sq_pref
SC m_sq_pref_nop, 8, 256, 1, 0, 0xE0D00000
    pref    @r10
    nop
ES m_sq_pref_nop

! ----- do two instructions issue together? ------------------------------------------
! A; B; CLRMAC. CLRMAC takes one cycle and pairs with nothing, so the body is 2 cycles
! when A and B issue together and 3 when they do not, whatever the alignment.
SC p_base
    clrmac
ES p_base
SC p_nop_nop
    nop
    nop
    clrmac
ES p_nop_nop
SC p_mov_add
    mov     r1,r2
    add     r2,r3
    clrmac
ES p_mov_add
SC p_mov_mov
    mov     r1,r2
    mov     r2,r3
    clrmac
ES p_mov_mov
SC p_mov_cmp
    mov     r1,r2
    cmp/eq  r2,r3
    clrmac
ES p_mov_cmp
SC p_mov_ldaddr
    mov     r9,r3
    mov.l   @r3,r1
    clrmac
ES p_mov_ldaddr
SC p_mov_stdata
    mov     r1,r2
    mov.l   r2,@r10
    clrmac
ES p_mov_stdata
SC p_add_mov
    add     r1,r2
    mov     r2,r3
    clrmac
ES p_add_mov
SC p_add_cmp
    add     r1,r2
    cmp/eq  r2,r3
    clrmac
ES p_add_cmp
SC p_add_tst
    add     r1,r2
    tst     r2,r2
    clrmac
ES p_add_tst
SC p_add_ldaddr
    add     #0,r9
    mov.l   @r9,r1
    clrmac
ES p_add_ldaddr
SC p_add_stdata
    add     r1,r2
    mov.l   r2,@r10
    clrmac
ES p_add_stdata
SC p_add_staddr
    add     #0,r10
    mov.l   r2,@r10
    clrmac
ES p_add_staddr
SC p_add_ld_indep
    add     r1,r2
    mov.l   @r9,r3
    clrmac
ES p_add_ld_indep
SC p_ld_add
    mov.l   @r9,r1
    add     r1,r2
    clrmac
ES p_ld_add
SC p_ld_mov
    mov.l   @r9,r1
    mov     r1,r2
    clrmac
ES p_ld_mov
SC p_ld_cmp
    mov.l   @r9,r1
    cmp/eq  r1,r2
    clrmac
ES p_ld_cmp
SC p_ld_add_indep
    mov.l   @r9,r1
    add     r3,r2
    clrmac
ES p_ld_add_indep
SC p_cmp_bt
    cmp/gt  r1,r1
    bt      1f
1:  clrmac
ES p_cmp_bt
SC p_cmp_movt
    cmp/gt  r1,r1
    movt    r2
    clrmac
ES p_cmp_movt
SC p_cmp_addc
    cmp/gt  r1,r1
    addc    r1,r2
    clrmac
ES p_cmp_addc
SC p_dt_bt
    dt      r2
    bt      1f
1:  clrmac
ES p_dt_bt
SC p_addc_bt
    addc    r1,r2
    bt      1f
1:  clrmac
ES p_addc_bt
SC p_add_bt
    add     r1,r2
    bt      1f
1:  clrmac
ES p_add_bt
SC p_same_dest
    add     r1,r2
    mov     r3,r2
    clrmac
ES p_same_dest
SC p_cmp_cmp
    cmp/eq  r1,r2
    cmp/gt  r1,r2
    clrmac
ES p_cmp_cmp
SC p_fmov_fadd
    fmov    fr0,fr1
    fadd    fr1,fr2
    clrmac
ES p_fmov_fadd
SC p_fld_fadd
    fmov.s  @r9,fr1
    fadd    fr1,fr2
    clrmac
ES p_fld_fadd
SC p_fadd_fmov
    fadd    fr0,fr1
    fmov    fr1,fr2
    clrmac
ES p_fadd_fmov
SC p_fadd_fst
    fadd    fr0,fr1
    fmov.s  fr1,@r10
    clrmac
ES p_fadd_fst
SC p_lds_float
    lds     r1,fpul
    float   fpul,fr1
    clrmac
ES p_lds_float
SC p_add_fadd
    add     r1,r2
    fadd    fr0,fr1
    clrmac
ES p_add_fadd
SC p_fcmp_bt
    fcmp/gt fr0,fr0
    bt      1f
1:  clrmac
ES p_fcmp_bt

! ----- where a taken branch lands ----------------------------------------------------
! Bodies of an even length, so every copy's target has the alignment the loop gives it.
SC t_bra_same
    bra     1f
    nop
1:  nop
    nop
ES t_bra_same
SC t_bra_other
    bra     1f
    nop
    nop
1:  nop
ES t_bra_other
SC t_bra_same_ex
    bra     1f
    nop
1:  add     r1,r2
    add     r1,r3
ES t_bra_same_ex
SC t_bra_other_ex
    bra     1f
    nop
    add     r1,r2
1:  add     r1,r3
ES t_bra_other_ex
SC t_bra_far
    bra     1f
    nop
    .rept   16
    nop
    .endr
1:  nop
    nop
ES t_bra_far
SC t_bf_next
    bf      1f
1:  nop
    nop
    nop
ES t_bf_next
SC t_bf_over2
    bf      1f
    nop
    nop
1:  nop
ES t_bf_over2
SC t_bf_over3
    bf      1f
    nop
    nop
    nop
1:  nop
    nop
ES t_bf_over3
SC t_bf_far
    bf      1f
    .rept   17
    nop
    .endr
1:  nop
    nop
ES t_bf_far
SC t_bfs_same
    bf/s    1f
    nop
1:  nop
    nop
ES t_bfs_same
SC t_bfs_other
    bf/s    1f
    nop
    nop
1:  nop
ES t_bfs_other
! a conditional branch over one instruction
SC k_bf_add
    bf      1f
    add     r1,r2
1:
ES k_bf_add
SC k_bf_ld
    bf      1f
    mov.l   @r9,r1
1:
ES k_bf_ld
SC k_bf_co
    bf      1f
    clrmac
1:
ES k_bf_co
SC k_bf_fdiv
    bf      1f
    fdiv    fr0,fr1
1:
ES k_bf_fdiv
SC k_bf_nop_add
    bf      1f
    nop
1:  add     r1,r2
ES k_bf_nop_add
SC k_bf_nop_nop_nop
    bf      1f
    nop
1:  nop
    nop
ES k_bf_nop_nop_nop
SC k_bt_nt_add
    bt      1f
    add     r1,r2
1:
ES k_bt_nt_add
SC k_sett_bt_add
    sett
    bt      1f
    add     r1,r2
1:  clrt
ES k_sett_bt_add
SC k_bfs_over1
    bf/s    1f
    nop
    add     r1,r2
1:
ES k_bfs_over1
SC k_bra_over1
    bra     1f
    nop
    add     r1,r2
1:
ES k_bra_over1

! ----- more instructions -------------------------------------------------------------
SC o_macl
    mac.l   @r9+,@r10+
    add     #-4,r9
    add     #-4,r10
ES o_macl
SC o_macw
    mac.w   @r9+,@r10+
    add     #-2,r9
    add     #-2,r10
ES o_macw
SC o_mac_base
    nop
    add     #-4,r9
    add     #-4,r10
ES o_mac_base
SC o_ldc_sr
    stc     sr,r1
    ldc     r1,sr
ES o_ldc_sr
SC o_ldc_sr_add
    stc     sr,r1
    ldc     r1,sr
    add     r2,r3
ES o_ldc_sr_add
SC o_ldsl_pr
    mov.l   @r9+,r2
    add     #-4,r9
    lds.l   @r9+,pr
    add     #-4,r9
ES o_ldsl_pr
SC o_stsl_pr
    sts.l   pr,@-r10
    add     #4,r10
ES o_stsl_pr
SC o_stcl_gbr
    stc.l   gbr,@-r10
    add     #4,r10
ES o_stcl_gbr
SC o_ldsl_macl
    lds.l   @r9+,macl
    add     #-4,r9
ES o_ldsl_macl
SC o_fmov_d, 32, 256, 2
    fmov    dr0,dr2
    fmov    dr2,dr4
ES o_fmov_d
SC o_fschg_fmov
    fschg
    fmov    @r9,dr2
    fschg
ES o_fschg_fmov
SC o_ld_ld_st
    mov.l   @r9,r1
    mov.l   @(4,r9),r2
    mov.l   r1,@r10
    mov.l   r2,@(4,r10)
ES o_ld_ld_st
SC o_typical
    mov.l   @r9,r1
    add     r1,r2
    cmp/gt  r2,r3
    bt      1f
    add     #1,r4
1:  mov.l   r2,@r10
ES o_typical

! ----- do the operands change the time? (flag 8: varied FPU values; 16: integer) ------
SC v_fadd, 32, 256, 8
    fadd    fr0,fr1
ES v_fadd
SC v_fmul, 32, 256, 8
    fmul    fr0,fr1
ES v_fmul
SC v_fdiv, 32, 256, 8
    fdiv    fr0,fr1
ES v_fdiv
SC v_fdiv_indep, 32, 256, 8
    fdiv    fr0,fr1
    fdiv    fr2,fr3
ES v_fdiv_indep
SC v_fsqrt, 32, 256, 8
    fsqrt   fr1
ES v_fsqrt
SC v_fmac, 32, 256, 8
    fmac    fr0,fr2,fr1
ES v_fmac
SC v_fipr, 32, 256, 8
    fipr    fv4,fv0
ES v_fipr
SC v_fsca, 32, 256, 8
    lds     r1,fpul
    fsca    fpul,dr2
    add     r3,r1
ES v_fsca
SC v_ddiv, 32, 256, 10
    fdiv    dr0,dr2
ES v_ddiv
SC v_dmul, 32, 256, 10
    fmul    dr0,dr2
ES v_dmul
SC v_mull, 32, 256, 16
    mul.l   r1,r2
ES v_mull
SC v_dmuls, 32, 256, 16
    dmuls.l r1,r2
ES v_dmuls
SC v_div1, 32, 256, 16
    div1    r1,r2
ES v_div1
SC v_shad, 32, 256, 16
    shad    r1,r2
ES v_shad
SC v_shld, 32, 256, 16
    shld    r3,r2
ES v_shld

! ----- the FPU without chains: A; B; STC GBR,R7 ---------------------------------------
! STC GBR takes two cycles and pairs with nothing (CLRMAC turned out to wait for the
! FPU). Every destination is rewritten from a constant each copy, so no copy waits for
! the one before.
SC f_base
    stc     gbr,r7
ES f_base
SC f_clrmac_fadd
    fldi1   fr1
    fadd    fr0,fr1
    clrmac
ES f_clrmac_fadd
SC f_stc_fadd
    fldi1   fr1
    fadd    fr0,fr1
    stc     gbr,r7
ES f_stc_fadd
SC f_fmov_fcmp
    fmov    fr0,fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fmov_fcmp
SC f_fld_fcmp
    fmov.s  @r9,fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fld_fcmp
SC f_fldi_fcmp
    fldi1   fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fldi_fcmp
SC f_fsts_fcmp
    fsts    fpul,fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fsts_fcmp
SC f_fneg_fcmp
    fneg    fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fneg_fcmp
SC f_fmov_fst
    fmov    fr0,fr1
    fmov.s  fr1,@r10
    stc     gbr,r7
ES f_fmov_fst
SC f_fmov_fmov
    fmov    fr0,fr1
    fmov    fr1,fr2
    stc     gbr,r7
ES f_fmov_fmov
SC f_fld_fmov
    fmov.s  @r9,fr1
    fmov    fr1,fr2
    stc     gbr,r7
ES f_fld_fmov
SC f_fld_fst
    fmov.s  @r9,fr1
    fmov.s  fr1,@r10
    stc     gbr,r7
ES f_fld_fst
SC f_float_fcmp
    float   fpul,fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_float_fcmp
SC f_float_fmov
    float   fpul,fr1
    fmov    fr1,fr2
    stc     gbr,r7
ES f_float_fmov
SC f_float_fst
    float   fpul,fr1
    fmov.s  fr1,@r10
    stc     gbr,r7
ES f_float_fst
SC f_float_base
    float   fpul,fr1
    stc     gbr,r7
ES f_float_base
SC f_fadd_fcmp
    fldi1   fr1
    fadd    fr0,fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fadd_fcmp
SC f_fadd_fmov
    fldi1   fr1
    fadd    fr0,fr1
    fmov    fr1,fr2
    stc     gbr,r7
ES f_fadd_fmov
SC f_fadd_fst
    fldi1   fr1
    fadd    fr0,fr1
    fmov.s  fr1,@r10
    stc     gbr,r7
ES f_fadd_fst
SC f_fadd_ftrc
    fldi1   fr1
    fadd    fr0,fr1
    ftrc    fr1,fpul
    stc     gbr,r7
ES f_fadd_ftrc
SC f_fadd_fadd
    fldi1   fr1
    fadd    fr0,fr1
    fldi1   fr2
    fadd    fr1,fr2
    stc     gbr,r7
ES f_fadd_fadd
SC f_fadd_indep
    fldi1   fr1
    fadd    fr0,fr1
    fldi1   fr2
    fadd    fr0,fr2
    stc     gbr,r7
ES f_fadd_indep
SC f_fmul_fcmp
    fldi1   fr1
    fmul    fr0,fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fmul_fcmp
SC f_fmac_fcmp
    fldi1   fr1
    fmac    fr0,fr2,fr1
    fcmp/eq fr1,fr3
    stc     gbr,r7
ES f_fmac_fcmp
SC f_fdiv_base
    fldi1   fr1
    fdiv    fr0,fr1
    stc     gbr,r7
ES f_fdiv_base
SC f_fdiv_fcmp
    fldi1   fr1
    fdiv    fr0,fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fdiv_fcmp
SC f_fsqrt_fcmp
    fldi1   fr1
    fsqrt   fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fsqrt_fcmp
SC f_fipr_base
    fldi1   fr3
    fipr    fv4,fv0
    stc     gbr,r7
ES f_fipr_base
SC f_fipr_fcmp
    fldi1   fr3
    fipr    fv4,fv0
    fcmp/eq fr3,fr4
    stc     gbr,r7
ES f_fipr_fcmp
SC f_ftrv_base
    ftrv    xmtrx,fv0
    stc     gbr,r7
ES f_ftrv_base
SC f_ftrv_fcmp
    ftrv    xmtrx,fv0
    fcmp/eq fr3,fr4
    stc     gbr,r7
ES f_ftrv_fcmp
SC f_fsca_fcmp
    fsca    fpul,dr2
    fcmp/eq fr2,fr4
    stc     gbr,r7
ES f_fsca_fcmp
SC f_fsrra_base
    fldi1   fr1
    fsrra   fr1
    stc     gbr,r7
ES f_fsrra_base
SC f_fsrra_fcmp
    fldi1   fr1
    fsrra   fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES f_fsrra_fcmp
SC f_fcmp_bt
    fcmp/gt fr0,fr0
    bt      1f
1:  stc     gbr,r7
ES f_fcmp_bt
SC f_fcmp_movt
    fcmp/gt fr0,fr0
    movt    r2
    stc     gbr,r7
ES f_fcmp_movt
SC f_fcmp_base
    fcmp/gt fr0,fr0
    stc     gbr,r7
ES f_fcmp_base
SC f_ftrc_sts
    ftrc    fr0,fpul
    sts     fpul,r2
    stc     gbr,r7
ES f_ftrc_sts
SC f_ftrc_sts_add
    ftrc    fr0,fpul
    sts     fpul,r2
    add     r2,r3
    stc     gbr,r7
ES f_ftrc_sts_add
SC f_ftrc_base
    ftrc    fr0,fpul
    stc     gbr,r7
ES f_ftrc_base
SC f_sts_add
    sts     fpul,r2
    add     r2,r3
    stc     gbr,r7
ES f_sts_add
SC f_lds_float
    lds     r1,fpul
    float   fpul,fr1
    stc     gbr,r7
ES f_lds_float
SC f_lds_fsts
    lds     r1,fpul
    fsts    fpul,fr1
    stc     gbr,r7
ES f_lds_fsts
SC f_flds_ftrc
    flds    fr0,fpul
    sts     fpul,r2
    stc     gbr,r7
ES f_flds_ftrc
SC f_add_fadd
    fldi1   fr1
    add     r1,r2
    fadd    fr0,fr1
    stc     gbr,r7
ES f_add_fadd
SC f_mull_base
    mul.l   r1,r2
    stc     gbr,r7
ES f_mull_base
SC f_mull_sts
    mul.l   r1,r2
    sts     macl,r3
    stc     gbr,r7
ES f_mull_sts
SC f_mull_fadd
    fldi1   fr1
    mul.l   r1,r2
    fadd    fr0,fr1
    stc     gbr,r7
ES f_mull_fadd
SC f_dadd_fcmp, 32, 256, 2
    fmov    dr0,dr2
    fadd    dr0,dr2
    fcmp/eq dr2,dr4
    stc     gbr,r7
ES f_dadd_fcmp
SC f_dadd_base, 32, 256, 2
    fmov    dr0,dr2
    fadd    dr0,dr2
    stc     gbr,r7
ES f_dadd_base
SC f_dmul_base, 32, 256, 2
    fmov    dr0,dr2
    fmul    dr0,dr2
    stc     gbr,r7
ES f_dmul_base
SC f_ddiv_base, 32, 256, 2
    fmov    dr0,dr2
    fdiv    dr0,dr2
    stc     gbr,r7
ES f_ddiv_base

! ----- exceptions: TRAPA into a private handler and back (flag 32: the handler is
! RTE; NOP, flag 64: four NOPs first, 128: sixteen, 256: sixteen ADD R1,R2, one a cycle) -------------------------------------------------
SC e_trapa, 16, 256, 32
    trapa   #33
ES e_trapa
SC e_trapa_nop, 16, 256, 32
    trapa   #33
    nop
ES e_trapa_nop
SC e_trapa_add2, 16, 256, 32
    trapa   #33
    add     r1,r2
    add     r1,r3
ES e_trapa_add2
SC e_trapa_h4, 16, 256, 64
    trapa   #33
ES e_trapa_h4
SC e_trapa_add8, 16, 256, 32
    trapa   #33
    .rept   8
    add     r1,r2
    .endr
ES e_trapa_add8
SC e_trapa_add16, 16, 256, 32
    trapa   #33
    .rept   16
    add     r1,r2
    .endr
ES e_trapa_add16
SC e_trapa_add32, 8, 256, 32
    trapa   #33
    .rept   32
    add     r1,r2
    .endr
ES e_trapa_add32
SC e_trapa_h16, 16, 256, 128
    trapa   #33
ES e_trapa_h16
SC e_trapa_h16_add16, 16, 256, 128
    trapa   #33
    .rept   16
    add     r1,r2
    .endr
ES e_trapa_h16_add16
SC e_trapa_hadd, 16, 256, 256
    trapa   #33
ES e_trapa_hadd
SC e_trapa_hadd_add16, 16, 256, 256
    trapa   #33
    .rept   16
    add     r1,r2
    .endr
ES e_trapa_hadd_add16
SC e_base_add2, 16, 256, 0
    add     r1,r2
    add     r1,r3
ES e_base_add2

! ----- the other exceptions (flag 512: the handler steps SPC over the instruction and
! returns: STC SPC,R0; ADD #2,R0; LDC R0,SPC; RTE; NOP) --------------------------------
SC e_adv_trapa, 16, 256, 512
    trapa   #33
    nop
ES e_adv_trapa
SC e_adv_illegal, 16, 256, 512
    .word   0xFFFD
ES e_adv_illegal
SC e_adv_illegal_add8, 16, 256, 512
    .word   0xFFFD
    .rept   8
    add     r1,r2
    .endr
ES e_adv_illegal_add8
SC e_adv_addr_rd, 16, 256, 512
    mov.l   @r5,r2
ES e_adv_addr_rd
SC e_adv_addr_rd_add8, 16, 256, 512
    mov.l   @r5,r2
    .rept   8
    add     r1,r3
    .endr
ES e_adv_addr_rd_add8
SC e_adv_addr_wr, 16, 256, 512
    mov.l   r2,@r5
ES e_adv_addr_wr
SC e_adv_fpu, 16, 256, 1536
    fdiv    fr0,fr1
ES e_adv_fpu
SC e_adv_fpu_add8, 16, 256, 1536
    fdiv    fr0,fr1
    .rept   8
    add     r1,r3
    .endr
ES e_adv_fpu_add8
SC e_adv_slot, 16, 256, 512
    bra     1f
    .word   0xFFFD
1:  nop
ES e_adv_slot

! ----- write-through (flag 2048: CCR.CB = 0 while the kernel runs, so P1 writes through)
SC w_st_hit, 16, 256, 2048
    mov.l   r1,@r10
ES w_st_hit
SC w_st_hit_nop, 16, 256, 2048
    mov.l   r1,@r10
    nop
ES w_st_hit_nop
SC w_st_hit_add8, 16, 256, 2048
    mov.l   r1,@r10
    .rept   8
    add     r1,r2
    .endr
ES w_st_hit_add8
SC w_st_hit_add16, 16, 256, 2048
    mov.l   r1,@r10
    .rept   16
    add     r1,r2
    .endr
ES w_st_hit_add16
SC w_stb_hit, 16, 256, 2048
    mov.b   r1,@r10
ES w_stb_hit
SC w_st_st, 16, 256, 2048
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
ES w_st_st
SC w_st_ld, 16, 256, 2048
    mov.l   r1,@r10
    mov.l   @r10,r2
ES w_st_ld
SC w_st_ld_other, 16, 256, 2048
    mov.l   r1,@r10
    mov.l   @r9,r2
ES w_st_ld_other
SC w_ld_hit, 16, 256, 2048
    mov.l   @r9,r2
ES w_ld_hit
SC w_st_miss_walk, 8, 256, 2052, 0, _ts_walk
    mov.l   r1,@r10
    add     #32,r10
ES w_st_miss_walk
SC w_ld_miss_walk, 8, 256, 2052, _ts_walk
    mov.l   @r9,r1
    add     #32,r9
ES w_ld_miss_walk

! ----- the cache instructions on lines that are there ---------------------------------
SC c_ld_ocbi
    mov.l   @r9,r1
    ocbi    @r9
ES c_ld_ocbi
SC c_ld_ocbp
    mov.l   @r9,r1
    ocbp    @r9
ES c_ld_ocbp
SC c_st_ocbp
    mov.l   r1,@r9
    ocbp    @r9
ES c_st_ocbp
SC c_st_ocbwb
    mov.l   r1,@r9
    ocbwb   @r9
ES c_st_ocbwb
SC c_st_ocbi
    mov.l   r1,@r9
    ocbi    @r9
ES c_st_ocbi
SC c_ocbi_absent
    ocbi    @r9
ES c_ocbi_absent
SC c_ocbp_absent
    ocbp    @r9
ES c_ocbp_absent
SC c_movca_ocbi
    movca.l r0,@r9
    ocbi    @r9
ES c_movca_ocbi
SC c_pref_ocbi
    pref    @r9
    ocbi    @r9
ES c_pref_ocbi
SC c_pref_ocbi_add16
    pref    @r9
    .rept   16
    add     r1,r2
    .endr
    ocbi    @r9
ES c_pref_ocbi_add16
SC c_pref_ld_ocbi
    pref    @r9
    mov.l   @r9,r1
    ocbi    @r9
ES c_pref_ld_ocbi

SC c_ld_add8_ocbi
    mov.l   @r9,r1
    .rept   8
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add8_ocbi
SC c_ld_add16_ocbi
    mov.l   @r9,r1
    .rept   16
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add16_ocbi
! what a miss holds up (walks: every copy's first access misses)
SC m_miss_hit_other, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   @r10,r2
    add     #32,r9
ES m_miss_hit_other
SC m_miss_same4, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   @(4,r9),r2
    add     #32,r9
ES m_miss_same4
SC m_miss_same28, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   @(28,r9),r2
    add     #32,r9
ES m_miss_same28
SC m_miss_st_same, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   r1,@(4,r9)
    add     #32,r9
ES m_miss_st_same
SC m_miss_add8, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    .rept   8
    add     r2,r3
    .endr
    add     #32,r9
ES m_miss_add8
SC m_miss_use, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    add     r1,r2
    add     #32,r9
ES m_miss_use
SC m_stmiss_add8, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    .rept   8
    add     r2,r3
    .endr
    add     #32,r9
ES m_stmiss_add8
SC m_pref_add16_walk, 8, 256, 4, _ts_walk
    pref    @r9
    .rept   16
    add     r2,r3
    .endr
    add     #32,r9
ES m_pref_add16_walk
SC m_pref_ld_walk, 8, 256, 4, _ts_walk
    pref    @r9
    mov.l   @r9,r1
    add     #32,r9
ES m_pref_ld_walk

! ----- more of the bus -----------------------------------------------------------------
SC m_tas_p2, 16, 256, 0, 0, _ts_walk+0x20000000
    tas.b   @r10
ES m_tas_p2
SC m_pref_p2, 16, 256, 0, _ts_walk+0x20000000
    pref    @r9
ES m_pref_p2
SC m_ld_aica_reg, 8, 256, 0, 0xA0702800
    mov.l   @r9,r1
ES m_ld_aica_reg
SC m_ld_aica_ram, 8, 256, 0, 0xA0900000
    mov.l   @r9,r1
ES m_ld_aica_ram
SC m_ld_rtc, 8, 256, 0, 0xA0710000
    mov.l   @r9,r1
ES m_ld_rtc
SC m_ld_holly_sb, 16, 256, 0, 0xA05F6900
    mov.l   @r9,r1
ES m_ld_holly_sb
SC m_ld_flash, 8, 256, 0, 0xA0200000
    mov.l   @r9,r1
ES m_ld_flash
SC m_ldw_p2, 16, 256, 0, _ts_walk+0x20000000
    mov.w   @r9,r1
ES m_ldw_p2
SC m_stb_p2, 16, 256, 0, 0, _ts_walk+0x20000000
    mov.b   r1,@r10
ES m_stb_p2
SC m_ld_ld_p2, 16, 256, 0, _ts_walk+0x20000000
    mov.l   @r9,r1
    mov.l   @(4,r9),r2
ES m_ld_ld_p2
SC m_st_st_p2, 16, 256, 0, 0, _ts_walk+0x20000000
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
ES m_st_st_p2
SC m_ld_p2_add8, 16, 256, 0, _ts_walk+0x20000000
    mov.l   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES m_ld_p2_add8
SC m_st_p2_add8, 16, 256, 0, 0, _ts_walk+0x20000000
    mov.l   r1,@r10
    .rept   8
    add     r2,r3
    .endr
ES m_st_p2_add8
SC m_st_p2_add16, 16, 256, 0, 0, _ts_walk+0x20000000
    mov.l   r1,@r10
    .rept   16
    add     r2,r3
    .endr
ES m_st_p2_add16

! ----- more rows of the manual's table --------------------------------------------------
! buf_a + 8 holds the run's FPSCR and + 12 its SR (r9 points at buf_a + 0)
SC r_stcl_sr
    stc.l   sr,@-r10
    add     #4,r10
ES r_stcl_sr
SC r_stcl_vbr
    stc.l   vbr,@-r10
    add     #4,r10
ES r_stcl_vbr
SC r_ldcl_gbr
    ldc.l   @r9+,gbr
    add     #-4,r9
ES r_ldcl_gbr
SC r_ldcl_sr
    mov     r9,r3
    add     #12,r3
    ldc.l   @r3+,sr
ES r_ldcl_sr
SC r_ldcl_sr_base
    mov     r9,r3
    add     #12,r3
    nop
ES r_ldcl_sr_base
SC r_ldcl_ssr
    ldc.l   @r9+,ssr
    add     #-4,r9
ES r_ldcl_ssr
SC r_ldsl_fpul
    lds.l   @r9+,fpul
    add     #-4,r9
ES r_ldsl_fpul
SC r_stsl_fpul
    sts.l   fpul,@-r10
    add     #4,r10
ES r_stsl_fpul
SC r_stsl_fpscr
    sts.l   fpscr,@-r10
    add     #4,r10
ES r_stsl_fpscr
SC r_ldsl_fpscr
    mov     r9,r3
    add     #8,r3
    lds.l   @r3+,fpscr
ES r_ldsl_fpscr
SC r_stsl_macl
    sts.l   macl,@-r10
    add     #4,r10
ES r_stsl_macl
SC r_fldinc
    fmov.s  @r9+,fr1
    add     #-4,r9
ES r_fldinc
SC r_fstdec
    fmov.s  fr0,@-r10
    add     #4,r10
ES r_fstdec
SC r_fstr0
    fmov.s  fr0,@(r0,r10)
ES r_fstr0
SC r_ldbdisp
    mov.b   @(1,r9),r0
ES r_ldbdisp
SC r_stwdisp
    mov.w   r0,@(2,r10)
ES r_stwdisp
SC r_rotr
    rotr    r2
ES r_rotr
SC r_rotcr
    rotcr   r2
ES r_rotcr
SC r_shal
    shal    r2
ES r_shal
SC r_shlr2
    shlr2   r2
ES r_shlr2
SC r_extuw
    extu.w  r1,r2
ES r_extuw
SC r_extsb
    exts.b  r1,r2
ES r_extsb
SC r_cmpge
    cmp/ge  r1,r2
ES r_cmpge
SC r_cmphi
    cmp/hi  r1,r2
ES r_cmphi
SC r_cmppz
    cmp/pz  r2
ES r_cmppz
SC r_subv
    subv    r1,r2
ES r_subv
SC r_ori
    or      #1,r0
ES r_ori
SC r_xori
    xor     #1,r0
ES r_xori
SC r_xorb
    xor.b   #0,@(r0,gbr)
ES r_xorb
SC r_ldssmach
    lds     r1,mach
ES r_ldssmach
SC r_ldcvbr
    stc     vbr,r3
    ldc     r3,vbr
ES r_ldcvbr
SC r_ldcdbr
    ldc     r1,dbr
ES r_ldcdbr
SC r_bts_tk
    sett
    bt/s    1f
    nop
1:  clrt
ES r_bts_tk
SC r_bt_tk
    sett
    bt      1f
1:  clrt
    nop
ES r_bt_tk
SC r_fmovd_ld, 32, 256, 2
    fschg
    fmov    @r9,dr2
    fschg
    fmov    dr2,dr4
ES r_fmovd_ld
SC r_fcnvsd, 32, 256, 2
    lds     r1,fpul
    fcnvsd  fpul,dr2
ES r_fcnvsd
SC r_dfloat_use, 32, 256, 2
    float   fpul,dr2
    fcmp/eq dr2,dr4
    stc     gbr,r7
ES r_dfloat_use

! ----- latency against hold: X; k ADDs (one a cycle); FCMP of X's result; STC GBR, and X
! followed by an unrelated FADD or FMOV. The setup rewrites what X reads and writes.
SC l_fadd_0
    fldi1   fr1
    fadd    fr0,fr1
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fadd_0
SC l_fadd_1
    fldi1   fr1
    fadd    fr0,fr1
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fadd_1
SC l_fadd_2
    fldi1   fr1
    fadd    fr0,fr1
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fadd_2
SC l_fadd_3
    fldi1   fr1
    fadd    fr0,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fadd_3
SC l_fadd_4
    fldi1   fr1
    fadd    fr0,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fadd_4
SC h_fadd_fadd
    fldi1   fr1
    fadd    fr0,fr1
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fadd_fadd
SC h_fadd_fmov
    fldi1   fr1
    fadd    fr0,fr1
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fadd_fmov
SC h_fadd_base
    fldi1   fr1
    fadd    fr0,fr1
    stc     gbr,r7
ES h_fadd_base
SC l_fipr_0
    fldi1   fr3
    fipr    fv4,fv0
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_0
SC l_fipr_1
    fldi1   fr3
    fipr    fv4,fv0
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_1
SC l_fipr_2
    fldi1   fr3
    fipr    fv4,fv0
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_2
SC l_fipr_3
    fldi1   fr3
    fipr    fv4,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_3
SC l_fipr_4
    fldi1   fr3
    fipr    fv4,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_4
SC l_fipr_5
    fldi1   fr3
    fipr    fv4,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_5
SC l_fipr_6
    fldi1   fr3
    fipr    fv4,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_6
SC l_fipr_8
    fldi1   fr3
    fipr    fv4,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fipr_8
SC h_fipr_fadd
    fldi1   fr3
    fipr    fv4,fv0
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fipr_fadd
SC h_fipr_fmov
    fldi1   fr3
    fipr    fv4,fv0
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fipr_fmov
SC h_fipr_base
    fldi1   fr3
    fipr    fv4,fv0
    stc     gbr,r7
ES h_fipr_base
SC l_ftrv_0
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_0
SC l_ftrv_2
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_2
SC l_ftrv_4
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_4
SC l_ftrv_5
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_5
SC l_ftrv_6
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_6
SC l_ftrv_7
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_7
SC l_ftrv_8
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_8
SC l_ftrv_10
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_ftrv_10
SC h_ftrv_fadd
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_ftrv_fadd
SC h_ftrv_fmov
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    fmov    fr8,fr9
    stc     gbr,r7
ES h_ftrv_fmov
SC h_ftrv_base
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    stc     gbr,r7
ES h_ftrv_base
SC l_ftrv0_0
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_0
SC l_ftrv0_2
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_2
SC l_ftrv0_4
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_4
SC l_ftrv0_5
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_5
SC l_ftrv0_6
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_6
SC l_ftrv0_7
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_7
SC l_ftrv0_8
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_8
SC l_ftrv0_10
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr0,fr8
    stc     gbr,r7
ES l_ftrv0_10
SC h_ftrv0_fadd
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_ftrv0_fadd
SC h_ftrv0_fmov
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    fmov    fr8,fr9
    stc     gbr,r7
ES h_ftrv0_fmov
SC h_ftrv0_base
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    stc     gbr,r7
ES h_ftrv0_base
SC l_fsca_0
    fsca    fpul,dr2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_0
SC l_fsca_1
    fsca    fpul,dr2
    add     r1,r2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_1
SC l_fsca_2
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_2
SC l_fsca_3
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_3
SC l_fsca_4
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_4
SC l_fsca_5
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_5
SC l_fsca_6
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_6
SC l_fsca_8
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr2,fr8
    stc     gbr,r7
ES l_fsca_8
SC h_fsca_fadd
    fsca    fpul,dr2
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fsca_fadd
SC h_fsca_fmov
    fsca    fpul,dr2
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fsca_fmov
SC h_fsca_base
    fsca    fpul,dr2
    stc     gbr,r7
ES h_fsca_base
SC l_fsca3_0
    fsca    fpul,dr2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_0
SC l_fsca3_1
    fsca    fpul,dr2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_1
SC l_fsca3_2
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_2
SC l_fsca3_3
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_3
SC l_fsca3_4
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_4
SC l_fsca3_5
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_5
SC l_fsca3_6
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_6
SC l_fsca3_8
    fsca    fpul,dr2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr3,fr8
    stc     gbr,r7
ES l_fsca3_8
SC h_fsca3_fadd
    fsca    fpul,dr2
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fsca3_fadd
SC h_fsca3_fmov
    fsca    fpul,dr2
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fsca3_fmov
SC h_fsca3_base
    fsca    fpul,dr2
    stc     gbr,r7
ES h_fsca3_base
SC l_fsrra_0
    fldi1   fr1
    fsrra   fr1
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_0
SC l_fsrra_1
    fldi1   fr1
    fsrra   fr1
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_1
SC l_fsrra_2
    fldi1   fr1
    fsrra   fr1
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_2
SC l_fsrra_3
    fldi1   fr1
    fsrra   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_3
SC l_fsrra_4
    fldi1   fr1
    fsrra   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_4
SC l_fsrra_5
    fldi1   fr1
    fsrra   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_5
SC l_fsrra_6
    fldi1   fr1
    fsrra   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_6
SC l_fsrra_8
    fldi1   fr1
    fsrra   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsrra_8
SC h_fsrra_fadd
    fldi1   fr1
    fsrra   fr1
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fsrra_fadd
SC h_fsrra_fmov
    fldi1   fr1
    fsrra   fr1
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fsrra_fmov
SC h_fsrra_base
    fldi1   fr1
    fsrra   fr1
    stc     gbr,r7
ES h_fsrra_base
SC l_fdiv_0
    fldi1   fr1
    fdiv    fr0,fr1
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fdiv_0
SC l_fdiv_8
    fldi1   fr1
    fdiv    fr0,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fdiv_8
SC l_fdiv_10
    fldi1   fr1
    fdiv    fr0,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fdiv_10
SC l_fdiv_11
    fldi1   fr1
    fdiv    fr0,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fdiv_11
SC l_fdiv_12
    fldi1   fr1
    fdiv    fr0,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fdiv_12
SC l_fdiv_13
    fldi1   fr1
    fdiv    fr0,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fdiv_13
SC h_fdiv_fadd
    fldi1   fr1
    fdiv    fr0,fr1
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fdiv_fadd
SC h_fdiv_fmov
    fldi1   fr1
    fdiv    fr0,fr1
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fdiv_fmov
SC h_fdiv_base
    fldi1   fr1
    fdiv    fr0,fr1
    stc     gbr,r7
ES h_fdiv_base
SC l_fsqrt_0
    fldi1   fr1
    fsqrt   fr1
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsqrt_0
SC l_fsqrt_8
    fldi1   fr1
    fsqrt   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsqrt_8
SC l_fsqrt_9
    fldi1   fr1
    fsqrt   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsqrt_9
SC l_fsqrt_10
    fldi1   fr1
    fsqrt   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsqrt_10
SC l_fsqrt_11
    fldi1   fr1
    fsqrt   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsqrt_11
SC l_fsqrt_12
    fldi1   fr1
    fsqrt   fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fsqrt_12
SC h_fsqrt_fadd
    fldi1   fr1
    fsqrt   fr1
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fsqrt_fadd
SC h_fsqrt_fmov
    fldi1   fr1
    fsqrt   fr1
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fsqrt_fmov
SC h_fsqrt_base
    fldi1   fr1
    fsqrt   fr1
    stc     gbr,r7
ES h_fsqrt_base
SC l_fmac_0
    fldi1   fr1
    fmac    fr0,fr2,fr1
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fmac_0
SC l_fmac_1
    fldi1   fr1
    fmac    fr0,fr2,fr1
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fmac_1
SC l_fmac_2
    fldi1   fr1
    fmac    fr0,fr2,fr1
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fmac_2
SC l_fmac_3
    fldi1   fr1
    fmac    fr0,fr2,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fmac_3
SC l_fmac_4
    fldi1   fr1
    fmac    fr0,fr2,fr1
    add     r1,r2
    add     r1,r2
    add     r1,r2
    add     r1,r2
    fcmp/eq fr1,fr8
    stc     gbr,r7
ES l_fmac_4
SC h_fmac_fadd
    fldi1   fr1
    fmac    fr0,fr2,fr1
    fldi1   fr9
    fadd    fr8,fr9
    stc     gbr,r7
ES h_fmac_fadd
SC h_fmac_fmov
    fldi1   fr1
    fmac    fr0,fr2,fr1
    fmov    fr8,fr9
    stc     gbr,r7
ES h_fmac_fmov
SC h_fmac_base
    fldi1   fr1
    fmac    fr0,fr2,fr1
    stc     gbr,r7
ES h_fmac_base

! ----- bus sequences --------------------------------------------------------------------
SC m_st_ld_p2, 16, 256, 0, _ts_walk+0x20000000, _ts_walk+0x20000040
    mov.l   r1,@r10
    mov.l   @r9,r2
ES m_st_ld_p2
SC m_st_holly_sb, 16, 256, 0, 0, 0xA05F6900
    mov.l   r0,@r10
ES m_st_holly_sb
SC m_st_pvr, 16, 256, 0, 0, 0xA05F8040
    mov.l   r0,@r10
ES m_st_pvr
SC m_st_pvr_add16, 16, 256, 0, 0, 0xA05F8040
    mov.l   r0,@r10
    .rept   16
    add     r2,r3
    .endr
ES m_st_pvr_add16
SC m_st_st_pvr, 16, 256, 0, 0, 0xA05F8040
    mov.l   r0,@r10
    mov.l   r0,@r10
ES m_st_st_pvr
SC c_st_ocbwb_add16
    mov.l   r1,@r9
    ocbwb   @r9
    .rept   16
    add     r2,r3
    .endr
ES c_st_ocbwb_add16
SC c_st_ocbwb_ld
    mov.l   r1,@r9
    ocbwb   @r9
    mov.l   @r10,r2
ES c_st_ocbwb_ld
SC c_st_ocbwb_ldp2, 32, 256, 0, 0, _ts_walk+0x20000000
    mov.l   r1,@r9
    ocbwb   @r9
    mov.l   @r10,r2
ES c_st_ocbwb_ldp2
SC c_st_ocbwb_base, 32, 256, 0, 0, _ts_walk+0x20000000
    mov.l   r1,@r9
    nop
    mov.l   @r10,r2
ES c_st_ocbwb_base
SC m_dirty_add16, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   r1,@(4,r9)
    .rept   16
    add     r2,r3
    .endr
    add     #32,r9
ES m_dirty_add16
SC m_dirty_add32, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   r1,@(4,r9)
    .rept   32
    add     r2,r3
    .endr
    add     #32,r9
ES m_dirty_add32
SC m_movca_add16_walk, 8, 256, 4, _ts_walk
    movca.l r0,@r9
    .rept   16
    add     r2,r3
    .endr
    add     #32,r9
ES m_movca_add16_walk
SC m_movca_add32_walk, 8, 256, 4, _ts_walk
    movca.l r0,@r9
    .rept   32
    add     r2,r3
    .endr
    add     #32,r9
ES m_movca_add32_walk

! ----- which addresses share an SDRAM row? Two uncached reads, of an address 13 MB into
! RAM and of the one that differs from it in bit k. MCR has RAS-down mode on: the row
! stays open, and an access to another row pays to change it.
SC m_row_2, 16, 256, 0, 0xACD10000, 0xACD10004
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_2
SC m_row_5, 16, 256, 0, 0xACD10000, 0xACD10020
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_5
SC m_row_6, 16, 256, 0, 0xACD10000, 0xACD10040
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_6
SC m_row_8, 16, 256, 0, 0xACD10000, 0xACD10100
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_8
SC m_row_9, 16, 256, 0, 0xACD10000, 0xACD10200
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_9
SC m_row_10, 16, 256, 0, 0xACD10000, 0xACD10400
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_10
SC m_row_11, 16, 256, 0, 0xACD10000, 0xACD10800
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_11
SC m_row_12, 16, 256, 0, 0xACD10000, 0xACD11000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_12
SC m_row_13, 16, 256, 0, 0xACD10000, 0xACD12000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_13
SC m_row_14, 16, 256, 0, 0xACD10000, 0xACD14000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_14
SC m_row_15, 16, 256, 0, 0xACD10000, 0xACD18000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_15
SC m_row_16, 16, 256, 0, 0xACD10000, 0xACD00000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_16
SC m_row_17, 16, 256, 0, 0xACD10000, 0xACD30000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_17
SC m_row_18, 16, 256, 0, 0xACD10000, 0xACD50000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_18
SC m_row_19, 16, 256, 0, 0xACD10000, 0xACD90000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_19
SC m_row_20, 16, 256, 0, 0xACD10000, 0xACC10000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_20
SC m_row_21, 16, 256, 0, 0xACD10000, 0xACF10000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_21
SC m_row_22, 16, 256, 0, 0xACD10000, 0xAC910000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_22
SC m_row_23, 16, 256, 0, 0xACD10000, 0xAC510000
    mov.l   @r9,r1
    mov.l   @r10,r2
ES m_row_23
SC m_roww_5, 16, 256, 0, 0xACD10000, 0xACD10020
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_5
SC m_roww_10, 16, 256, 0, 0xACD10000, 0xACD10400
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_10
SC m_roww_11, 16, 256, 0, 0xACD10000, 0xACD10800
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_11
SC m_roww_12, 16, 256, 0, 0xACD10000, 0xACD11000
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_12
SC m_roww_20, 16, 256, 0, 0xACD10000, 0xACC10000
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_20
SC m_roww_21, 16, 256, 0, 0xACD10000, 0xACF10000
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_21
SC m_roww_22, 16, 256, 0, 0xACD10000, 0xAC910000
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_22
SC m_roww_23, 16, 256, 0, 0xACD10000, 0xAC510000
    mov.l   r1,@r9
    mov.l   r1,@r10
ES m_roww_23
SC m_rowrw_5, 16, 256, 0, 0xACD10000, 0xACD10020
    mov.l   @r9,r1
    mov.l   r1,@r10
ES m_rowrw_5
SC m_rowrw_22, 16, 256, 0, 0xACD10000, 0xAC910000
    mov.l   @r9,r1
    mov.l   r1,@r10
ES m_rowrw_22


! ----- round 6: what the timing model (crates/accucast-core/src/sh4/timing.rs, bsc.rs) could
! not settle from the rounds before ------------------------------------------------------
! A pair across a 1 KB boundary: only the 2R kernel at the odd alignment reaches one.
SC q_page_nop, 256
    nop
ES q_page_nop
! Does a later, quicker write of a register hide an earlier, slower one from a reader?
SC q_ld_mov_add
    mov.l   @r9,r1
    mov     r3,r1
    add     r1,r2
ES q_ld_mov_add
SC q_fadd_fldi_fcmp
    fadd    fr0,fr1
    fldi1   fr1
    fcmp/eq fr1,fr2
    stc     gbr,r7
ES q_fadd_fldi_fcmp
! Does the divide's last step keep an FADD out of F1? k independent FADDs behind an FDIV.
    .irp    k, 8,9,10,11,12,13
SC q_fdiv_fadd\k
    fdiv    fr0,fr1
    .set    qn, \k
    .irp    r, 2,3,4,5,6,7,2,3,4,5,6,7,2,3,4,5
    .if     qn > 0
    fadd    fr0,fr\r
    .endif
    .set    qn, qn - 1
    .endr
ES q_fdiv_fadd\k
    .endr
SC q_fdiv_fst
    fdiv    fr0,fr1
    fmov.s  fr1,@r10
ES q_fdiv_fst
! What FIPR waits for when its operand comes from a load or from an FADD.
SC q_fld_fipr
    fmov.s  @r9,fr3
    fipr    fv4,fv0
    stc     gbr,r7
ES q_fld_fipr
SC q_fadd_fipr
    fadd    fr0,fr3
    fipr    fv4,fv0
    stc     gbr,r7
ES q_fadd_fipr
! Which instructions wait behind an FTRV as STC GBR does (h_ftrv_base: two cycles).
    .macro  FTRV4
    fldi1   fr0
    fldi1   fr1
    fldi1   fr2
    fldi1   fr3
    ftrv    xmtrx,fv0
    .endm
SC h_ftrv_stspr
    FTRV4
    sts     pr,r7
ES h_ftrv_stspr
SC h_ftrv_clrmac
    FTRV4
    clrmac
ES h_ftrv_clrmac
SC h_ftrv_ldc
    FTRV4
    ldc     r1,ssr
ES h_ftrv_ldc
SC h_ftrv_add2
    FTRV4
    add     r1,r2
    add     r1,r2
ES h_ftrv_add2
SC h_ftrv_ld2
    FTRV4
    mov.l   @r9,r1
    mov.l   @r9,r1
ES h_ftrv_ld2
! After a store has missed and put a dirty line out: is only its own line slow to use?
SC q_stmiss_hit_other, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    mov.l   @r10,r2
    add     #32,r9
ES q_stmiss_hit_other
SC q_stmiss_st_same, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    mov.l   r1,@(4,r9)
    add     #32,r9
ES q_stmiss_st_same
SC q_stmiss_ld_same, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    mov.l   @(4,r9),r2
    add     #32,r9
ES q_stmiss_ld_same
! A load straight after an RTE's return: does it wait as a TRAPA there does?
SC e_trapa_add4, 16, 256, 32
    trapa   #33
    add     r2,r3
    add     r2,r3
    add     r2,r3
    add     r2,r3
ES e_trapa_add4
SC e_trapa_ld4, 16, 256, 32
    trapa   #33
    mov.l   @r9,r1
    add     r2,r3
    add     r2,r3
    add     r2,r3
ES e_trapa_ld4
SC e_trapa_st4, 16, 256, 32
    trapa   #33
    mov.l   r1,@r10
    add     r2,r3
    add     r2,r3
    add     r2,r3
ES e_trapa_st4
! What follows a load of SR issues like a branch's target.
SC q_ldc_sr_nop2
    stc     sr,r1
    ldc     r1,sr
    nop
    nop
ES q_ldc_sr_nop2
! On-chip registers: the CPU's own (PMCTR), the bus controller's (RTCNT), the timers'
! (TCNT0, which KOS reads), the interrupt controller's (IPRA); alone and with one to three
! ADDs behind, in case the peripheral clock (a quarter of the CPU's) sets the pace.
    .macro  ONCHIP name, addr, ins:vararg
    .irp    k, 0,1,2,3
SC q_\name\()_\k, 16, 256, 0, \addr, \addr
    \ins
    .set    qn, \k
    .rept   3
    .if     qn > 0
    add     r2,r3
    .endif
    .set    qn, qn - 1
    .endr
ES q_\name\()_\k
    .endr
    .endm
    ONCHIP  ld_mmucr, 0xFF000010, mov.l @r9,r1
    ONCHIP  ld_pmctr, 0xFF100008, mov.l @r9,r1
    ONCHIP  ld_rtcnt, 0xFF800020, mov.w @r9,r1
    ONCHIP  ld_tcnt0, 0xFFD8000C, mov.l @r9,r1
    ONCHIP  ld_ipra, 0xFFD00004, mov.w @r9,r1
    ONCHIP  st_qacr, 0xFF000038, mov.l r0,@r10
    ONCHIP  st_tcor1, 0xFFD80014, mov.l r1,@r10
    ONCHIP  st_tcr1, 0xFFD8001C, mov.w r0,@r10
! OCBI at different distances behind the load that filled its line.
    .irp    k, 2,4,6,10,12
SC c_ld_add\k\()_ocbi
    mov.l   @r9,r1
    .rept   \k
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add\k\()_ocbi
    .endr
! Double precision: STC behind a FLOAT, and the FMOV of half a register before an FADD.
SC q_dfloat_stc, 32, 256, 2
    float   fpul,dr2
    stc     gbr,r7
ES q_dfloat_stc
SC q_dfmov_dadd, 32, 256, 2
    fmov    dr0,dr2
    fadd    dr0,dr2
ES q_dfmov_dadd
SC q_dfmov_dadd_add8, 32, 256, 2
    fmov    dr0,dr2
    fadd    dr0,dr2
    .rept   8
    add     r2,r3
    .endr
ES q_dfmov_dadd_add8


! ----- round 7 -----------------------------------------------------------------------------
! What an instruction that writes a floating-point register waits for when an earlier
! result for that register is still on its way (round 6: FLDI behind FTRV, FADD and a
! double FADD waited), and what a reader, a store and a second writer see then.
SC w_float_fldi
    float   fpul,fr1
    fldi1   fr1
    .rept   12
    add     r2,r3
    .endr
ES w_float_fldi
SC w_float_fmov
    float   fpul,fr1
    fmov    fr1,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_float_fmov
SC w_float_fst
    float   fpul,fr1
    fmov.s  fr1,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_float_fst
SC w_float_fld
    float   fpul,fr1
    fmov.s  @r9,fr1
    .rept   12
    add     r2,r3
    .endr
ES w_float_fld
SC w_float_float
    float   fpul,fr1
    float   fpul,fr1
    .rept   12
    add     r2,r3
    .endr
ES w_float_float
SC w_float_fldi_fmov
    float   fpul,fr1
    fldi1   fr1
    fmov    fr1,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_float_fldi_fmov
SC w_float_fmovto
    float   fpul,fr1
    fmov    fr9,fr1
    .rept   12
    add     r2,r3
    .endr
ES w_float_fmovto
SC w_fadd_fldi
    fadd    fr0,fr1
    fldi1   fr1
    .rept   12
    add     r2,r3
    .endr
ES w_fadd_fldi
SC w_fadd_fmov
    fadd    fr0,fr1
    fmov    fr1,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_fadd_fmov
SC w_fadd_fst
    fadd    fr0,fr1
    fmov.s  fr1,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_fadd_fst
SC w_fmul_fldi
    fmul    fr0,fr1
    fldi1   fr1
    .rept   12
    add     r2,r3
    .endr
ES w_fmul_fldi
SC w_fmul_fmov
    fmul    fr0,fr1
    fmov    fr1,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_fmul_fmov
SC w_fmul_fst
    fmul    fr0,fr1
    fmov.s  fr1,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_fmul_fst
SC w_fdiv_fldi
    fdiv    fr0,fr1
    fldi1   fr1
    .rept   16
    add     r2,r3
    .endr
ES w_fdiv_fldi
SC w_fdiv_fmov
    fdiv    fr0,fr1
    fmov    fr1,fr8
    .rept   16
    add     r2,r3
    .endr
ES w_fdiv_fmov
SC w_fdiv_fst
    fdiv    fr0,fr1
    fmov.s  fr1,@r10
    .rept   16
    add     r2,r3
    .endr
ES w_fdiv_fst
SC w_fdiv_fld
    fdiv    fr0,fr1
    fmov.s  @r9,fr1
    .rept   16
    add     r2,r3
    .endr
ES w_fdiv_fld
SC w_fdiv_float
    fdiv    fr0,fr1
    float   fpul,fr1
    .rept   16
    add     r2,r3
    .endr
ES w_fdiv_float
SC w_fdiv_fldi_fmov
    fdiv    fr0,fr1
    fldi1   fr1
    fmov    fr1,fr8
    .rept   16
    add     r2,r3
    .endr
ES w_fdiv_fldi_fmov
SC w_fdiv_fmovto
    fdiv    fr0,fr1
    fmov    fr9,fr1
    .rept   16
    add     r2,r3
    .endr
ES w_fdiv_fmovto
SC w_fsqrt_fldi
    fsqrt   fr1
    fldi1   fr1
    .rept   16
    add     r2,r3
    .endr
ES w_fsqrt_fldi
SC w_fsqrt_fmov
    fsqrt   fr1
    fmov    fr1,fr8
    .rept   16
    add     r2,r3
    .endr
ES w_fsqrt_fmov
SC w_fsqrt_fst
    fsqrt   fr1
    fmov.s  fr1,@r10
    .rept   16
    add     r2,r3
    .endr
ES w_fsqrt_fst
SC w_fsrra_fldi
    fsrra   fr1
    fldi1   fr1
    .rept   12
    add     r2,r3
    .endr
ES w_fsrra_fldi
SC w_fsrra_fmov
    fsrra   fr1
    fmov    fr1,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_fsrra_fmov
SC w_fsrra_fst
    fsrra   fr1
    fmov.s  fr1,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_fsrra_fst
SC w_fipr_fldi
    fipr    fv4,fv0
    fldi1   fr3
    .rept   12
    add     r2,r3
    .endr
ES w_fipr_fldi
SC w_fipr_fmov
    fipr    fv4,fv0
    fmov    fr3,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_fipr_fmov
SC w_fipr_fst
    fipr    fv4,fv0
    fmov.s  fr3,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_fipr_fst
SC w_fipr_fld
    fipr    fv4,fv0
    fmov.s  @r9,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_fipr_fld
SC w_fipr_float
    fipr    fv4,fv0
    float   fpul,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_fipr_float
SC w_fipr_fldi_fmov
    fipr    fv4,fv0
    fldi1   fr3
    fmov    fr3,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_fipr_fldi_fmov
SC w_fipr_fmovto
    fipr    fv4,fv0
    fmov    fr9,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_fipr_fmovto
SC w_ftrv0_fldi
    ftrv    xmtrx,fv0
    fldi1   fr0
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv0_fldi
SC w_ftrv0_fmov
    ftrv    xmtrx,fv0
    fmov    fr0,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv0_fmov
SC w_ftrv0_fst
    ftrv    xmtrx,fv0
    fmov.s  fr0,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv0_fst
SC w_ftrv0_fld
    ftrv    xmtrx,fv0
    fmov.s  @r9,fr0
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv0_fld
SC w_ftrv0_float
    ftrv    xmtrx,fv0
    float   fpul,fr0
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv0_float
SC w_ftrv0_fldi_fmov
    ftrv    xmtrx,fv0
    fldi1   fr0
    fmov    fr0,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv0_fldi_fmov
SC w_ftrv0_fmovto
    ftrv    xmtrx,fv0
    fmov    fr9,fr0
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv0_fmovto
SC w_ftrv1_fldi
    ftrv    xmtrx,fv0
    fldi1   fr1
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv1_fldi
SC w_ftrv1_fmov
    ftrv    xmtrx,fv0
    fmov    fr1,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv1_fmov
SC w_ftrv1_fst
    ftrv    xmtrx,fv0
    fmov.s  fr1,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv1_fst
SC w_ftrv2_fldi
    ftrv    xmtrx,fv0
    fldi1   fr2
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv2_fldi
SC w_ftrv2_fmov
    ftrv    xmtrx,fv0
    fmov    fr2,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv2_fmov
SC w_ftrv2_fst
    ftrv    xmtrx,fv0
    fmov.s  fr2,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv2_fst
SC w_ftrv3_fldi
    ftrv    xmtrx,fv0
    fldi1   fr3
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv3_fldi
SC w_ftrv3_fmov
    ftrv    xmtrx,fv0
    fmov    fr3,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv3_fmov
SC w_ftrv3_fst
    ftrv    xmtrx,fv0
    fmov.s  fr3,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv3_fst
SC w_ftrv3_fld
    ftrv    xmtrx,fv0
    fmov.s  @r9,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv3_fld
SC w_ftrv3_float
    ftrv    xmtrx,fv0
    float   fpul,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv3_float
SC w_ftrv3_fldi_fmov
    ftrv    xmtrx,fv0
    fldi1   fr3
    fmov    fr3,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv3_fldi_fmov
SC w_ftrv3_fmovto
    ftrv    xmtrx,fv0
    fmov    fr9,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_ftrv3_fmovto
SC w_fsca0_fldi
    fsca    fpul,dr0
    fldi1   fr0
    .rept   12
    add     r2,r3
    .endr
ES w_fsca0_fldi
SC w_fsca0_fmov
    fsca    fpul,dr0
    fmov    fr0,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_fsca0_fmov
SC w_fsca0_fst
    fsca    fpul,dr0
    fmov.s  fr0,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_fsca0_fst
SC w_fsca1_fldi
    fsca    fpul,dr0
    fldi1   fr1
    .rept   12
    add     r2,r3
    .endr
ES w_fsca1_fldi
SC w_fsca1_fmov
    fsca    fpul,dr0
    fmov    fr1,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_fsca1_fmov
SC w_fsca1_fst
    fsca    fpul,dr0
    fmov.s  fr1,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_fsca1_fst
! FPUL the same way.
SC w_ftrc_lds
    ftrc    fr0,fpul
    lds     r1,fpul
    .rept   12
    add     r2,r3
    .endr
ES w_ftrc_lds
SC w_ftrc_flds
    ftrc    fr0,fpul
    flds    fr2,fpul
    .rept   12
    add     r2,r3
    .endr
ES w_ftrc_flds
SC w_ftrc_sts
    ftrc    fr0,fpul
    sts     fpul,r1
    .rept   12
    add     r2,r3
    .endr
ES w_ftrc_sts
! Double precision: each half of the result.
SC w_dadd_fldi_hi, 32, 256, 2
    fadd    dr0,dr2
    fmov    fr8,fr2
    .rept   12
    add     r2,r3
    .endr
ES w_dadd_fldi_hi
SC w_dadd_fmov_hi, 32, 256, 2
    fadd    dr0,dr2
    fmov    fr2,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_dadd_fmov_hi
SC w_dadd_fst_hi, 32, 256, 2
    fadd    dr0,dr2
    fmov.s  fr2,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_dadd_fst_hi
SC w_dadd_fldi_lo, 32, 256, 2
    fadd    dr0,dr2
    fmov    fr8,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_dadd_fldi_lo
SC w_dadd_fmov_lo, 32, 256, 2
    fadd    dr0,dr2
    fmov    fr3,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_dadd_fmov_lo
SC w_dadd_fst_lo, 32, 256, 2
    fadd    dr0,dr2
    fmov.s  fr3,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_dadd_fst_lo
SC w_dmul_fldi_hi, 32, 256, 2
    fmul    dr0,dr2
    fmov    fr8,fr2
    .rept   12
    add     r2,r3
    .endr
ES w_dmul_fldi_hi
SC w_dmul_fmov_hi, 32, 256, 2
    fmul    dr0,dr2
    fmov    fr2,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_dmul_fmov_hi
SC w_dmul_fst_hi, 32, 256, 2
    fmul    dr0,dr2
    fmov.s  fr2,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_dmul_fst_hi
SC w_dmul_fldi_lo, 32, 256, 2
    fmul    dr0,dr2
    fmov    fr8,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_dmul_fldi_lo
SC w_dmul_fmov_lo, 32, 256, 2
    fmul    dr0,dr2
    fmov    fr3,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_dmul_fmov_lo
SC w_dmul_fst_lo, 32, 256, 2
    fmul    dr0,dr2
    fmov.s  fr3,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_dmul_fst_lo
SC w_dfloat_fldi_hi, 32, 256, 2
    float   fpul,dr2
    fmov    fr8,fr2
    .rept   12
    add     r2,r3
    .endr
ES w_dfloat_fldi_hi
SC w_dfloat_fmov_hi, 32, 256, 2
    float   fpul,dr2
    fmov    fr2,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_dfloat_fmov_hi
SC w_dfloat_fst_hi, 32, 256, 2
    float   fpul,dr2
    fmov.s  fr2,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_dfloat_fst_hi
SC w_dfloat_fldi_lo, 32, 256, 2
    float   fpul,dr2
    fmov    fr8,fr3
    .rept   12
    add     r2,r3
    .endr
ES w_dfloat_fldi_lo
SC w_dfloat_fmov_lo, 32, 256, 2
    float   fpul,dr2
    fmov    fr3,fr8
    .rept   12
    add     r2,r3
    .endr
ES w_dfloat_fmov_lo
SC w_dfloat_fst_lo, 32, 256, 2
    float   fpul,dr2
    fmov.s  fr3,@r10
    .rept   12
    add     r2,r3
    .endr
ES w_dfloat_fst_lo
SC w_ddiv_fldi_hi, 32, 256, 2
    fdiv    dr0,dr2
    fmov    fr8,fr2
    .rept   28
    add     r2,r3
    .endr
ES w_ddiv_fldi_hi
SC w_ddiv_fmov_hi, 32, 256, 2
    fdiv    dr0,dr2
    fmov    fr2,fr8
    .rept   28
    add     r2,r3
    .endr
ES w_ddiv_fmov_hi
SC w_ddiv_fst_hi, 32, 256, 2
    fdiv    dr0,dr2
    fmov.s  fr2,@r10
    .rept   28
    add     r2,r3
    .endr
ES w_ddiv_fst_hi
SC w_ddiv_fldi_lo, 32, 256, 2
    fdiv    dr0,dr2
    fmov    fr8,fr3
    .rept   28
    add     r2,r3
    .endr
ES w_ddiv_fldi_lo
SC w_ddiv_fmov_lo, 32, 256, 2
    fdiv    dr0,dr2
    fmov    fr3,fr8
    .rept   28
    add     r2,r3
    .endr
ES w_ddiv_fmov_lo
SC w_ddiv_fst_lo, 32, 256, 2
    fdiv    dr0,dr2
    fmov.s  fr3,@r10
    .rept   28
    add     r2,r3
    .endr
ES w_ddiv_fst_lo
! Integer registers: two writers of one register side by side, a quick write behind a
! slow one, and two instructions that both set T.
SC q_ld_mov
    mov.l   @r9,r1
    mov     r3,r1
    add     r5,r6
    add     r5,r6
    add     r5,r6
ES q_ld_mov
SC q_ld_nop_mov
    mov.l   @r9,r1
    nop
    mov     r3,r1
    nop
ES q_ld_nop_mov
SC q_mov_mov_same
    mov     r3,r1
    mov     r4,r1
    add     r5,r6
ES q_mov_mov_same
SC q_mov_mov_other
    mov     r3,r1
    mov     r4,r7
    add     r5,r6
ES q_mov_mov_other
SC q_add_mov_same
    add     r3,r1
    mov     r4,r1
    nop
ES q_add_mov_same
SC q_cmp_cmp
    cmp/eq  r1,r2
    cmp/hi  r3,r4
    add     r5,r6
ES q_cmp_cmp
SC q_cmp_tst_nop
    cmp/eq  r1,r2
    tst     r3,r4
    nop
ES q_cmp_tst_nop
SC q_ld_mov_add2
    mov.l   @r9,r1
    mov     r5,r1
    add     r1,r2
    add     r1,r6
ES q_ld_mov_add2
SC q_mull_mov
    mul.l   r1,r2
    sts     macl,r3
    mov     r4,r3
    add     r3,r5
    add     r3,r6
ES q_mull_mov
SC q_page_pairs, 64
    add     r2,r3
    add     r2,r3
    nop
    nop
ES q_page_pairs
! Accesses in the two cycles after an RTE lands.
SC e_trapa_add_ld3, 16, 256, 32
    trapa   #33
    add     r2,r3
    mov.l   @r9,r1
    add     r2,r3
    add     r2,r3
ES e_trapa_add_ld3
SC e_trapa_add2_ld2, 16, 256, 32
    trapa   #33
    add     r2,r3
    add     r2,r3
    mov.l   @r9,r1
    add     r2,r3
ES e_trapa_add2_ld2
SC e_trapa_add3_ld, 16, 256, 32
    trapa   #33
    add     r2,r3
    add     r2,r3
    add     r2,r3
    mov.l   @r9,r1
ES e_trapa_add3_ld
SC e_trapa_pref4, 16, 256, 32
    trapa   #33
    pref    @r9
    add     r2,r3
    add     r2,r3
    add     r2,r3
ES e_trapa_pref4
! A store miss that puts a dirty line out, and more stores or loads on the new line.
SC q_stmiss_st3, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    mov.l   r1,@(4,r9)
    mov.l   r1,@(8,r9)
    add     #32,r9
ES q_stmiss_st3
SC q_stmiss_st4, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    mov.l   r1,@(4,r9)
    mov.l   r1,@(8,r9)
    mov.l   r1,@(12,r9)
    add     #32,r9
ES q_stmiss_st4
SC q_stmiss_st6, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    mov.l   r1,@(4,r9)
    mov.l   r1,@(8,r9)
    mov.l   r1,@(12,r9)
    mov.l   r1,@(16,r9)
    mov.l   r1,@(20,r9)
    add     #32,r9
ES q_stmiss_st6
SC q_stmiss_st8, 8, 256, 4, _ts_walk
    mov.l   r1,@r9
    mov.l   r1,@(4,r9)
    mov.l   r1,@(8,r9)
    mov.l   r1,@(12,r9)
    mov.l   r1,@(16,r9)
    mov.l   r1,@(20,r9)
    mov.l   r1,@(24,r9)
    mov.l   r1,@(28,r9)
    add     #32,r9
ES q_stmiss_st8
SC q_ldmiss_ld2, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   @(4,r9),r2
    add     #32,r9
ES q_ldmiss_ld2
SC q_ldmiss_ld4, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   @(4,r9),r2
    mov.l   @(8,r9),r2
    mov.l   @(12,r9),r2
    add     #32,r9
ES q_ldmiss_ld4
SC q_ldmiss_ld8, 8, 256, 4, _ts_walk
    mov.l   @r9,r1
    mov.l   @(4,r9),r2
    mov.l   @(8,r9),r2
    mov.l   @(12,r9),r2
    mov.l   @(16,r9),r2
    mov.l   @(20,r9),r2
    mov.l   @(24,r9),r2
    mov.l   @(28,r9),r2
    add     #32,r9
ES q_ldmiss_ld8
! OCBI at the other distances behind the fill.
SC c_ld_add1_ocbi
    mov.l   @r9,r1
    .rept   1
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add1_ocbi
SC c_ld_add3_ocbi
    mov.l   @r9,r1
    .rept   3
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add3_ocbi
SC c_ld_add5_ocbi
    mov.l   @r9,r1
    .rept   5
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add5_ocbi
SC c_ld_add7_ocbi
    mov.l   @r9,r1
    .rept   7
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add7_ocbi
SC c_ld_add9_ocbi
    mov.l   @r9,r1
    .rept   9
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add9_ocbi
SC c_ld_add11_ocbi
    mov.l   @r9,r1
    .rept   11
    add     r2,r3
    .endr
    ocbi    @r9
ES c_ld_add11_ocbi
! On-chip registers again: further modules, 8-bit accesses, and enough ADDs behind an
! access to see what holds the pipeline and what only keeps the next access waiting.
SC q_ld_tcnt0_6, 16, 256, 0, 0xFFD8000C, 0xFFD8000C
    mov.l   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_tcnt0_6
SC q_ld_tcnt0_7, 16, 256, 0, 0xFFD8000C, 0xFFD8000C
    mov.l   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_tcnt0_7
SC q_ld_tcnt0_8, 16, 256, 0, 0xFFD8000C, 0xFFD8000C
    mov.l   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_tcnt0_8
SC q_ld_tcnt0_9, 16, 256, 0, 0xFFD8000C, 0xFFD8000C
    mov.l   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_tcnt0_9
SC q_ld_tcnt0_14, 16, 256, 0, 0xFFD8000C, 0xFFD8000C
    mov.l   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_tcnt0_14
SC q_ld_tcnt0_22, 16, 256, 0, 0xFFD8000C, 0xFFD8000C
    mov.l   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_tcnt0_22
SC q_ld_ipra_6, 16, 256, 0, 0xFFD00004, 0xFFD00004
    mov.w   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_ipra_6
SC q_ld_ipra_7, 16, 256, 0, 0xFFD00004, 0xFFD00004
    mov.w   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_ipra_7
SC q_ld_ipra_8, 16, 256, 0, 0xFFD00004, 0xFFD00004
    mov.w   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_ipra_8
SC q_ld_ipra_9, 16, 256, 0, 0xFFD00004, 0xFFD00004
    mov.w   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_ipra_9
SC q_ld_ipra_14, 16, 256, 0, 0xFFD00004, 0xFFD00004
    mov.w   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_ipra_14
SC q_ld_ipra_22, 16, 256, 0, 0xFFD00004, 0xFFD00004
    mov.w   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_ipra_22
SC q_st_tcr1_6, 16, 256, 0, 0xFFD8001C, 0xFFD8001C
    mov.w   r0,@r10
    .rept   6
    add     r2,r3
    .endr
ES q_st_tcr1_6
SC q_st_tcr1_7, 16, 256, 0, 0xFFD8001C, 0xFFD8001C
    mov.w   r0,@r10
    .rept   7
    add     r2,r3
    .endr
ES q_st_tcr1_7
SC q_st_tcr1_8, 16, 256, 0, 0xFFD8001C, 0xFFD8001C
    mov.w   r0,@r10
    .rept   8
    add     r2,r3
    .endr
ES q_st_tcr1_8
SC q_st_tcr1_9, 16, 256, 0, 0xFFD8001C, 0xFFD8001C
    mov.w   r0,@r10
    .rept   9
    add     r2,r3
    .endr
ES q_st_tcr1_9
SC q_st_tcr1_14, 16, 256, 0, 0xFFD8001C, 0xFFD8001C
    mov.w   r0,@r10
    .rept   14
    add     r2,r3
    .endr
ES q_st_tcr1_14
SC q_st_tcr1_22, 16, 256, 0, 0xFFD8001C, 0xFFD8001C
    mov.w   r0,@r10
    .rept   22
    add     r2,r3
    .endr
ES q_st_tcr1_22
SC q_st_tcor1_6, 16, 256, 0, 0xFFD80014, 0xFFD80014
    mov.l   r1,@r10
    .rept   6
    add     r2,r3
    .endr
ES q_st_tcor1_6
SC q_st_tcor1_7, 16, 256, 0, 0xFFD80014, 0xFFD80014
    mov.l   r1,@r10
    .rept   7
    add     r2,r3
    .endr
ES q_st_tcor1_7
SC q_st_tcor1_8, 16, 256, 0, 0xFFD80014, 0xFFD80014
    mov.l   r1,@r10
    .rept   8
    add     r2,r3
    .endr
ES q_st_tcor1_8
SC q_st_tcor1_9, 16, 256, 0, 0xFFD80014, 0xFFD80014
    mov.l   r1,@r10
    .rept   9
    add     r2,r3
    .endr
ES q_st_tcor1_9
SC q_st_tcor1_14, 16, 256, 0, 0xFFD80014, 0xFFD80014
    mov.l   r1,@r10
    .rept   14
    add     r2,r3
    .endr
ES q_st_tcor1_14
SC q_st_tcor1_22, 16, 256, 0, 0xFFD80014, 0xFFD80014
    mov.l   r1,@r10
    .rept   22
    add     r2,r3
    .endr
ES q_st_tcor1_22
SC q_ld_rtcnt_6, 16, 256, 0, 0xFF800020, 0xFF800020
    mov.w   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_rtcnt_6
SC q_ld_rtcnt_7, 16, 256, 0, 0xFF800020, 0xFF800020
    mov.w   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_rtcnt_7
SC q_ld_rtcnt_8, 16, 256, 0, 0xFF800020, 0xFF800020
    mov.w   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_rtcnt_8
SC q_ld_rtcnt_9, 16, 256, 0, 0xFF800020, 0xFF800020
    mov.w   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_rtcnt_9
SC q_ld_rtcnt_14, 16, 256, 0, 0xFF800020, 0xFF800020
    mov.w   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_rtcnt_14
SC q_ld_rtcnt_22, 16, 256, 0, 0xFF800020, 0xFF800020
    mov.w   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_rtcnt_22
SC q_ld_tstr_0, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
ES q_ld_tstr_0
SC q_ld_tstr_1, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   1
    add     r2,r3
    .endr
ES q_ld_tstr_1
SC q_ld_tstr_2, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   2
    add     r2,r3
    .endr
ES q_ld_tstr_2
SC q_ld_tstr_3, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   3
    add     r2,r3
    .endr
ES q_ld_tstr_3
SC q_ld_tstr_6, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_tstr_6
SC q_ld_tstr_7, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_tstr_7
SC q_ld_tstr_8, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_tstr_8
SC q_ld_tstr_9, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_tstr_9
SC q_ld_tstr_14, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_tstr_14
SC q_ld_tstr_22, 16, 256, 0, 0xFFD80004, 0xFFD80004
    mov.b   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_tstr_22
SC q_st_tocr_0, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
ES q_st_tocr_0
SC q_st_tocr_1, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   1
    add     r2,r3
    .endr
ES q_st_tocr_1
SC q_st_tocr_2, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   2
    add     r2,r3
    .endr
ES q_st_tocr_2
SC q_st_tocr_3, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   3
    add     r2,r3
    .endr
ES q_st_tocr_3
SC q_st_tocr_6, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   6
    add     r2,r3
    .endr
ES q_st_tocr_6
SC q_st_tocr_7, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   7
    add     r2,r3
    .endr
ES q_st_tocr_7
SC q_st_tocr_8, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   8
    add     r2,r3
    .endr
ES q_st_tocr_8
SC q_st_tocr_9, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   9
    add     r2,r3
    .endr
ES q_st_tocr_9
SC q_st_tocr_14, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   14
    add     r2,r3
    .endr
ES q_st_tocr_14
SC q_st_tocr_22, 16, 256, 0, 0xFFD80000, 0xFFD80000
    mov.b   r0,@r10
    .rept   22
    add     r2,r3
    .endr
ES q_st_tocr_22
SC q_st_wtcsr_0, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
ES q_st_wtcsr_0
SC q_st_wtcsr_1, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   1
    add     r2,r3
    .endr
ES q_st_wtcsr_1
SC q_st_wtcsr_2, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   2
    add     r2,r3
    .endr
ES q_st_wtcsr_2
SC q_st_wtcsr_3, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   3
    add     r2,r3
    .endr
ES q_st_wtcsr_3
SC q_st_wtcsr_6, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   6
    add     r2,r3
    .endr
ES q_st_wtcsr_6
SC q_st_wtcsr_7, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   7
    add     r2,r3
    .endr
ES q_st_wtcsr_7
SC q_st_wtcsr_8, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   8
    add     r2,r3
    .endr
ES q_st_wtcsr_8
SC q_st_wtcsr_9, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   9
    add     r2,r3
    .endr
ES q_st_wtcsr_9
SC q_st_wtcsr_14, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   14
    add     r2,r3
    .endr
ES q_st_wtcsr_14
SC q_st_wtcsr_22, 16, 256, 0, 0xFFC0000C, 0xFFC0000C
    mov.w   r0,@r10
    .rept   22
    add     r2,r3
    .endr
ES q_st_wtcsr_22
SC q_ld_frqcr_0, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
ES q_ld_frqcr_0
SC q_ld_frqcr_1, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   1
    add     r2,r3
    .endr
ES q_ld_frqcr_1
SC q_ld_frqcr_2, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   2
    add     r2,r3
    .endr
ES q_ld_frqcr_2
SC q_ld_frqcr_3, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   3
    add     r2,r3
    .endr
ES q_ld_frqcr_3
SC q_ld_frqcr_6, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_frqcr_6
SC q_ld_frqcr_7, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_frqcr_7
SC q_ld_frqcr_8, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_frqcr_8
SC q_ld_frqcr_9, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_frqcr_9
SC q_ld_frqcr_14, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_frqcr_14
SC q_ld_frqcr_22, 16, 256, 0, 0xFFC00000, 0xFFC00000
    mov.w   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_frqcr_22
SC q_ld_dmaor_0, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
ES q_ld_dmaor_0
SC q_ld_dmaor_1, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   1
    add     r2,r3
    .endr
ES q_ld_dmaor_1
SC q_ld_dmaor_2, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   2
    add     r2,r3
    .endr
ES q_ld_dmaor_2
SC q_ld_dmaor_3, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   3
    add     r2,r3
    .endr
ES q_ld_dmaor_3
SC q_ld_dmaor_6, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_dmaor_6
SC q_ld_dmaor_7, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_dmaor_7
SC q_ld_dmaor_8, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_dmaor_8
SC q_ld_dmaor_9, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_dmaor_9
SC q_ld_dmaor_14, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_dmaor_14
SC q_ld_dmaor_22, 16, 256, 0, 0xFFA00040, 0xFFA00040
    mov.l   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_dmaor_22
SC q_ld_r64cnt_0, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
ES q_ld_r64cnt_0
SC q_ld_r64cnt_1, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   1
    add     r2,r3
    .endr
ES q_ld_r64cnt_1
SC q_ld_r64cnt_2, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   2
    add     r2,r3
    .endr
ES q_ld_r64cnt_2
SC q_ld_r64cnt_3, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   3
    add     r2,r3
    .endr
ES q_ld_r64cnt_3
SC q_ld_r64cnt_6, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_r64cnt_6
SC q_ld_r64cnt_7, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_r64cnt_7
SC q_ld_r64cnt_8, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_r64cnt_8
SC q_ld_r64cnt_9, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_r64cnt_9
SC q_ld_r64cnt_14, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_r64cnt_14
SC q_ld_r64cnt_22, 16, 256, 0, 0xFFC80000, 0xFFC80000
    mov.b   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_r64cnt_22
SC q_ld_scfsr2_0, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
ES q_ld_scfsr2_0
SC q_ld_scfsr2_1, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   1
    add     r2,r3
    .endr
ES q_ld_scfsr2_1
SC q_ld_scfsr2_2, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   2
    add     r2,r3
    .endr
ES q_ld_scfsr2_2
SC q_ld_scfsr2_3, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   3
    add     r2,r3
    .endr
ES q_ld_scfsr2_3
SC q_ld_scfsr2_6, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_scfsr2_6
SC q_ld_scfsr2_7, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_scfsr2_7
SC q_ld_scfsr2_8, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_scfsr2_8
SC q_ld_scfsr2_9, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_scfsr2_9
SC q_ld_scfsr2_14, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_scfsr2_14
SC q_ld_scfsr2_22, 16, 256, 0, 0xFFE80010, 0xFFE80010
    mov.w   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_scfsr2_22
SC q_ld_bara_0, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
ES q_ld_bara_0
SC q_ld_bara_1, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   1
    add     r2,r3
    .endr
ES q_ld_bara_1
SC q_ld_bara_2, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   2
    add     r2,r3
    .endr
ES q_ld_bara_2
SC q_ld_bara_3, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   3
    add     r2,r3
    .endr
ES q_ld_bara_3
SC q_ld_bara_6, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_bara_6
SC q_ld_bara_7, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_bara_7
SC q_ld_bara_8, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_bara_8
SC q_ld_bara_9, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_bara_9
SC q_ld_bara_14, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_bara_14
SC q_ld_bara_22, 16, 256, 0, 0xFF200000, 0xFF200000
    mov.l   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_bara_22
SC q_ld_bcr1_0, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
ES q_ld_bcr1_0
SC q_ld_bcr1_1, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   1
    add     r2,r3
    .endr
ES q_ld_bcr1_1
SC q_ld_bcr1_2, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   2
    add     r2,r3
    .endr
ES q_ld_bcr1_2
SC q_ld_bcr1_3, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   3
    add     r2,r3
    .endr
ES q_ld_bcr1_3
SC q_ld_bcr1_6, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   6
    add     r2,r3
    .endr
ES q_ld_bcr1_6
SC q_ld_bcr1_7, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   7
    add     r2,r3
    .endr
ES q_ld_bcr1_7
SC q_ld_bcr1_8, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   8
    add     r2,r3
    .endr
ES q_ld_bcr1_8
SC q_ld_bcr1_9, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   9
    add     r2,r3
    .endr
ES q_ld_bcr1_9
SC q_ld_bcr1_14, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   14
    add     r2,r3
    .endr
ES q_ld_bcr1_14
SC q_ld_bcr1_22, 16, 256, 0, 0xFF800000, 0xFF800000
    mov.l   @r9,r1
    .rept   22
    add     r2,r3
    .endr
ES q_ld_bcr1_22
SC q_st_tcr1_ld_tcnt0, 16, 256, 0, 0xFFD8000C, 0xFFD8001C
    mov.w   r0,@r10
    mov.l   @r9,r1
ES q_st_tcr1_ld_tcnt0
SC q_st_tcr1_a8_ld_tcnt0, 16, 256, 0, 0xFFD8000C, 0xFFD8001C
    mov.w   r0,@r10
    .rept   8
    add     r2,r3
    .endr
    mov.l   @r9,r1
ES q_st_tcr1_a8_ld_tcnt0
SC q_st_tcr1_ld_ram, 16, 256, 0, 0, 0xFFD8001C
    mov.w   r0,@r10
    mov.l   @r9,r1
ES q_st_tcr1_ld_ram
SC q_st_tcr1_ld_p2, 16, 256, 0, _ts_walk+0x20000000, 0xFFD8001C
    mov.w   r0,@r10
    mov.l   @r9,r1
ES q_st_tcr1_ld_p2

! ----- round 8: the tile accelerator's input (area 4), which KOS feeds through the store
! queues. The words are end-of-list parameters (1: parameter type 0); no list is open.
SC m_sq_flush_ta, 8, 256, 4096, 0, 0xE0000000
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
    mov.l   r1,@(8,r10)
    mov.l   r1,@(12,r10)
    mov.l   r1,@(16,r10)
    mov.l   r1,@(20,r10)
    mov.l   r1,@(24,r10)
    mov.l   r1,@(28,r10)
    pref    @r10
ES m_sq_flush_ta
SC m_sq_pref_ta, 8, 256, 4096, 0, 0xE0000000
    pref    @r10
ES m_sq_pref_ta
SC m_sq_pref_ta_add8, 8, 256, 4096, 0, 0xE0000000
    pref    @r10
    .rept   8
    add     r2,r3
    .endr
ES m_sq_pref_ta_add8
SC m_sq_pref_ta_add24, 8, 256, 4096, 0, 0xE0000000
    pref    @r10
    .rept   24
    add     r2,r3
    .endr
ES m_sq_pref_ta_add24
SC m_sq_pref2_ta, 8, 256, 4096, 0, 0xE0000000
    pref    @r10
    pref    @r10
ES m_sq_pref2_ta
SC m_st_ta, 8, 256, 0, 0, 0xB0000000
    mov.l   r1,@r10
ES m_st_ta
SC m_st_ta_add16, 8, 256, 0, 0, 0xB0000000
    mov.l   r1,@r10
    .rept   16
    add     r2,r3
    .endr
ES m_st_ta_add16
! The same flush to RAM with work behind it, and two in a row.
SC m_sq_pref_add8, 8, 256, 1, 0, 0xE0D00000
    pref    @r10
    .rept   8
    add     r2,r3
    .endr
ES m_sq_pref_add8
SC m_sq_pref_add24, 8, 256, 1, 0, 0xE0D00000
    pref    @r10
    .rept   24
    add     r2,r3
    .endr
ES m_sq_pref_add24
SC m_sq_pref2, 8, 256, 1, 0, 0xE0D00000
    pref    @r10
    pref    @r10
ES m_sq_pref2

! ----- round 9: what a store-queue flush holds up ---------------------------------------
SC m_sq_flush_add8, 8, 256, 1, 0, 0xE0D00000
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
    mov.l   r1,@(8,r10)
    mov.l   r1,@(12,r10)
    mov.l   r1,@(16,r10)
    mov.l   r1,@(20,r10)
    mov.l   r1,@(24,r10)
    mov.l   r1,@(28,r10)
    pref    @r10
    .rept   8
    add     r2,r3
    .endr
ES m_sq_flush_add8
SC m_sq_flush_add16, 8, 256, 1, 0, 0xE0D00000
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
    mov.l   r1,@(8,r10)
    mov.l   r1,@(12,r10)
    mov.l   r1,@(16,r10)
    mov.l   r1,@(20,r10)
    mov.l   r1,@(24,r10)
    mov.l   r1,@(28,r10)
    pref    @r10
    .rept   16
    add     r2,r3
    .endr
ES m_sq_flush_add16
! The two queues in turn, as a copy through them goes.
SC m_sq_alt, 8, 256, 1, 0xE0D00020, 0xE0D00000
    mov.l   r1,@r10
    mov.l   r1,@(4,r10)
    mov.l   r1,@(8,r10)
    mov.l   r1,@(12,r10)
    mov.l   r1,@(16,r10)
    mov.l   r1,@(20,r10)
    mov.l   r1,@(24,r10)
    mov.l   r1,@(28,r10)
    pref    @r10
    mov.l   r1,@r9
    mov.l   r1,@(4,r9)
    mov.l   r1,@(8,r9)
    mov.l   r1,@(12,r9)
    mov.l   r1,@(16,r9)
    mov.l   r1,@(20,r9)
    mov.l   r1,@(24,r9)
    mov.l   r1,@(28,r9)
    pref    @r9
ES m_sq_alt
SC m_sq_st_other, 8, 256, 1, 0xE0D00020, 0xE0D00000
    pref    @r10
    mov.l   r1,@r9
ES m_sq_st_other
SC m_sq_st_same, 8, 256, 1, 0xE0D00020, 0xE0D00000
    pref    @r10
    mov.l   r1,@r10
ES m_sq_st_same
SC m_sq_st_same_add8, 8, 256, 1, 0xE0D00020, 0xE0D00000
    pref    @r10
    .rept   8
    add     r2,r3
    .endr
    mov.l   r1,@r10
ES m_sq_st_same_add8
SC m_sq_pref_other, 8, 256, 1, 0xE0D00020, 0xE0D00000
    pref    @r10
    pref    @r9
ES m_sq_pref_other

! ----- round 10: code with no instruction cache (KOS's cache routines, the cache suite and
! anything else that runs from P2): every 32-bit word of it is a read from RAM.
SC u_nop, 32, 256, 8192
    nop
ES u_nop
SC u_add, 32, 256, 8192
    add     r2,r3
ES u_add
SC u_add2, 32, 256, 8192
    add     r2,r3
    add     r4,r5
ES u_add2
SC u_nop_add, 32, 256, 8192
    nop
    add     r2,r3
ES u_nop_add
SC u_ld, 32, 256, 8192
    mov.l   @r9,r1
ES u_ld
SC u_ld_nop3, 32, 256, 8192
    mov.l   @r9,r1
    nop
    nop
    nop
ES u_ld_nop3
SC u_ld_use, 32, 256, 8192
    mov.l   @r9,r1
    add     r1,r2
ES u_ld_use
SC u_st, 32, 256, 8192
    mov.l   r1,@r10
ES u_st
SC u_ld_p2, 16, 256, 8192, _ts_walk+0x20000000
    mov.l   @r9,r1
ES u_ld_p2
SC u_ld_p2_nop3, 16, 256, 8192, _ts_walk+0x20000000
    mov.l   @r9,r1
    nop
    nop
    nop
ES u_ld_p2_nop3
SC u_ld_p2_nop7, 16, 256, 8192, _ts_walk+0x20000000
    mov.l   @r9,r1
    nop
    nop
    nop
    nop
    nop
    nop
    nop
ES u_ld_p2_nop7
SC u_st_p2, 16, 256, 8192, 0, _ts_walk+0x20000000
    mov.l   r1,@r10
ES u_st_p2
SC u_st_p2_nop3, 16, 256, 8192, 0, _ts_walk+0x20000000
    mov.l   r1,@r10
    nop
    nop
    nop
ES u_st_p2_nop3
SC u_st_p2_nop7, 16, 256, 8192, 0, _ts_walk+0x20000000
    mov.l   r1,@r10
    nop
    nop
    nop
    nop
    nop
    nop
    nop
ES u_st_p2_nop7
SC u_bra, 16, 256, 8192
    bra     1f
    nop
    1:
ES u_bra
SC u_bra_nop2, 16, 256, 8192
    bra     1f
    nop
    1:
    nop
    nop
ES u_bra_nop2
SC u_bra_far, 16, 256, 8192
    bra     1f
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    1:
ES u_bra_far
SC u_bt_not, 16, 256, 8192
    bt      1f
    nop
    1:
ES u_bt_not
SC u_mull, 32, 256, 8192
    mul.l   r1,r2
ES u_mull
SC u_fdiv, 16, 256, 8192
    fdiv    fr0,fr1
ES u_fdiv
SC u_fdiv_nop7, 16, 256, 8192
    fdiv    fr0,fr1
    nop
    nop
    nop
    nop
    nop
    nop
    nop
ES u_fdiv_nop7
SC u_fadd, 32, 256, 8192
    fadd    fr0,fr1
ES u_fadd
SC u_stc, 32, 256, 8192
    stc     gbr,r7
ES u_stc
SC u_ccr, 16, 256, 8192, 0xFF00001C
    mov.l   @r9,r1
ES u_ccr
SC u_ccr_st, 16, 256, 8192, 0xFF00001C
    mov.l   @r9,r1
    mov.l   r1,@r10
ES u_ccr_st
SC u_ocbi, 16, 256, 8192
    ocbi    @r9
ES u_ocbi
SC u_pref, 16, 256, 8192
    pref    @r9
ES u_pref
SC u_movca, 16, 256, 8192
    movca.l r0,@r10
ES u_movca

! ----- round 11: uncached code that reads its own literals, loops, and writes to another
! SDRAM bank, as compiled C does (the cache suite's scenarios).
SC u_ld_code, 16, 256, 8192, 0xACC02000
    mov.l   @r9,r1
ES u_ld_code
SC u_ld_code_nop3, 16, 256, 8192, 0xACC02000
    mov.l   @r9,r1
    nop
    nop
    nop
ES u_ld_code_nop3
SC u_ld_code_nop7, 16, 256, 8192, 0xACC02000
    mov.l   @r9,r1
    nop
    nop
    nop
    nop
    nop
    nop
    nop
ES u_ld_code_nop7
SC u_ldw_code_nop3, 16, 256, 8192, 0xACC02000
    mov.w   @r9,r1
    nop
    nop
    nop
ES u_ldw_code_nop3
SC u_lit_nop2, 16, 256, 8192
    mov.w   1f,r1
    bra     2f
    nop
    1:  .word 0x1234
    2:  nop
    nop
ES u_lit_nop2
SC u_loop2, 16, 256, 8192
    mov     #2,r1
    1:  dt      r1
    bf.s    1b
    nop
ES u_loop2
SC u_loop2_bf, 16, 256, 8192
    mov     #2,r1
    1:  dt      r1
    bf      1b
ES u_loop2_bf
SC u_loop3_nop4, 16, 256, 8192
    mov     #3,r1
    1:  nop
    nop
    nop
    nop
    dt      r1
    bf.s    1b
    nop
ES u_loop3_nop4
SC u_loop3_nop5, 16, 256, 8192
    mov     #3,r1
    1:  nop
    nop
    nop
    nop
    nop
    dt      r1
    bf.s    1b
    nop
ES u_loop3_nop5
SC u_st_b3, 16, 256, 8192, 0, 0xACC01000
    mov.l   r1,@r10
ES u_st_b3
SC u_st_b3_nop3, 16, 256, 8192, 0, 0xACC01000
    mov.l   r1,@r10
    nop
    nop
    nop
ES u_st_b3_nop3
SC u_st_b3_nop7, 16, 256, 8192, 0, 0xACC01000
    mov.l   r1,@r10
    nop
    nop
    nop
    nop
    nop
    nop
    nop
ES u_st_b3_nop7
SC u_ld_b3_nop3, 16, 256, 8192, 0xACC01000
    mov.l   @r9,r1
    nop
    nop
    nop
ES u_ld_b3_nop3
SC u_st3_b3, 16, 256, 8192, 0, 0xACC01000
    mov.l   r1,@r10
    add     r2,r3
    add     r2,r3
    mov.l   r1,@(4,r10)
    add     r2,r3
    add     r2,r3
    mov.l   r1,@(8,r10)
    add     r2,r3
ES u_st3_b3
SC u_ocarr, 16, 256, 8192, 0xF4001000
    mov.l   @r9,r1
ES u_ocarr
SC u_ld_st_stack, 16, 256, 8192, _ts_walk+0x20000000
    mov.l   @r9,r1
    mov.l   r1,@(4,r9)
ES u_ld_st_stack

    .pushsection .data.ts_desc,"aw"
    .globl  _ts_desc_end
_ts_desc_end:
    .popsection
