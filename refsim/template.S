/* Differential-test template for the SH-4 reference simulator (gdb's sim/sh)
 * and for accucast-core's interpreter. See refsim/README.md.
 *
 * run_case (at 0x1000) loads a test case from CASE, runs the case's 128
 * instruction slots, and stores the resulting state to OUT. The simulator
 * reads cases from stdin in a loop (_start) and writes OUT to stdout; the
 * Rust harness calls run_case directly. Both therefore execute the identical
 * load / run / dump code, so only the instruction under test can differ.
 *
 * Case and output layout (32-bit little-endian words):
 *    0..14  r0..r14        15 (offset 60) unused: r15 is the work pointer
 *   16 mach  17 macl  18 gbr  19 sr  20 fpscr  21 fpul
 *   22..37 FR bank 0 (fr0-15 with FPSCR.FR=0)   38..53 bank 1 (xf0-15)
 *   54..   (cases only) 128 halfword instruction slots, NOP padded
 *   then 64 words of scratch memory (SCR = CASE+472), which the case's loads and
 *   stores may touch; it is dumped after the state (OUT+216, 64 words)
 */
    /* Addresses of the case, output and PR-save buffers. The simulator build uses
       low RAM; the hardware build (build.sh hw) passes --defsym to put them in
       uncached RAM and links the code there too. */
    .ifndef CASE
    .set CASE,  0x3000
    .endif
    .ifndef OUT
    .set OUT,   0x3400
    .endif
    .ifndef SAVE
    .set SAVE,  0x3F00
    .endif
    .set CASE_BYTES, 728
    .set OUT_BYTES,  472
    .set SCR,   CASE+472

    .text
    .align 2
    .global run_case
run_case:
    sts     pr, r0              ! the caller's return address survives the test code
    mov.l   L_save, r1
    mov.l   r0, @r1
    ! copy the 128 instruction slots (64 longs) into EXEC
    mov.l   L_code, r1
    mov.l   L_exec, r2
    mov     #64, r3
1:  mov.l   @r1+, r0
    mov.l   r0, @r2
    add     #4, r2
    dt      r3
    bf      1b

    ! floating point banks, loaded with FPSCR = 0 (FR = SZ = PR = 0)
    mov     #0, r0
    lds     r0, fpscr
    mov.l   L_fr, r1
    fmov.s  @r1+, fr0
    fmov.s  @r1+, fr1
    fmov.s  @r1+, fr2
    fmov.s  @r1+, fr3
    fmov.s  @r1+, fr4
    fmov.s  @r1+, fr5
    fmov.s  @r1+, fr6
    fmov.s  @r1+, fr7
    fmov.s  @r1+, fr8
    fmov.s  @r1+, fr9
    fmov.s  @r1+, fr10
    fmov.s  @r1+, fr11
    fmov.s  @r1+, fr12
    fmov.s  @r1+, fr13
    fmov.s  @r1+, fr14
    fmov.s  @r1+, fr15
    frchg
    fmov.s  @r1+, fr0
    fmov.s  @r1+, fr1
    fmov.s  @r1+, fr2
    fmov.s  @r1+, fr3
    fmov.s  @r1+, fr4
    fmov.s  @r1+, fr5
    fmov.s  @r1+, fr6
    fmov.s  @r1+, fr7
    fmov.s  @r1+, fr8
    fmov.s  @r1+, fr9
    fmov.s  @r1+, fr10
    fmov.s  @r1+, fr11
    fmov.s  @r1+, fr12
    fmov.s  @r1+, fr13
    fmov.s  @r1+, fr14
    fmov.s  @r1+, fr15
    frchg

    ! mach, macl, gbr, sr, fpscr, fpul
    mov.l   L_spec, r1
    lds.l   @r1+, mach
    lds.l   @r1+, macl
    ldc.l   @r1+, gbr
    ! SR flags without LDC SR (the simulator's LDC SR corrupts xf1/xf2):
    ! S from bit 1, Q and M through DIV0S, T last from bit 0.
    mov.l   @r1+, r0
    clrs
    tst     #2, r0
    bt      1f
    sets
1:  mov     r0, r2
    shll16  r2
    shll2   r2
    shll2   r2
    shll2   r2                  ! bit 9 (M) is now bit 31
    mov     r2, r3
    shll    r3                  ! bit 8 (Q) is now bit 31
    div0s   r2, r3              ! M = r2.31, Q = r3.31
    shlr    r0                  ! T = bit 0
    lds.l   @r1+, fpscr
    lds.l   @r1+, fpul

    ! general registers, then the output pointer in r15
    mov.l   L_case, r15
    mov.l   @(60,r15), r1
    lds     r1, pr
    mov.l   @(4,r15), r1
    mov.l   @(8,r15), r2
    mov.l   @(12,r15), r3
    mov.l   @(16,r15), r4
    mov.l   @(20,r15), r5
    mov.l   @(24,r15), r6
    mov.l   @(28,r15), r7
    mov.l   @(32,r15), r8
    mov.l   @(36,r15), r9
    mov.l   @(40,r15), r10
    mov.l   @(44,r15), r11
    mov.l   @(48,r15), r12
    mov.l   @(52,r15), r13
    mov.l   @(56,r15), r14
    mov.l   @(0,r15), r0
    mov.l   L_out, r15
    bra     L_exec_start
    nop

    .align 2
L_code:  .long CASE+216
L_exec:  .long L_exec_start
L_fr:    .long CASE+88
L_spec:  .long CASE+64
L_case:  .long CASE
L_out:   .long OUT
L_save:  .long SAVE

    .align 2
L_exec_start:
    .space 256

    ! ---- epilogue: dump the state; falls out of the instruction slots ----
    mov.l   r0, @(0,r15)
    mov.l   r1, @(4,r15)
    mov.l   r2, @(8,r15)
    mov.l   r3, @(12,r15)
    mov.l   r4, @(16,r15)
    mov.l   r5, @(20,r15)
    mov.l   r6, @(24,r15)
    mov.l   r7, @(28,r15)
    mov.l   r8, @(32,r15)
    mov.l   r9, @(36,r15)
    mov.l   r10, @(40,r15)
    mov.l   r11, @(44,r15)
    mov.l   r12, @(48,r15)
    mov.l   r13, @(52,r15)
    mov.l   r14, @(56,r15)
    sts     pr, r1
    mov.l   r1, @(60,r15)
    stc     sr, r0
    mov     r15, r1
    add     #64, r1
    sts     mach, r2
    mov.l   r2, @r1
    add     #4, r1
    sts     macl, r2
    mov.l   r2, @r1
    add     #4, r1
    stc     gbr, r2
    mov.l   r2, @r1
    add     #4, r1
    mov.l   r0, @r1
    add     #4, r1
    sts     fpscr, r2
    mov.l   r2, @r1
    add     #4, r1
    sts     fpul, r2
    mov.l   r2, @r1
    add     #4, r1
    mov     #0, r0
    lds     r0, fpscr
    add     #64, r1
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
    add     #64, r1
    add     #64, r1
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
    ! scratch memory: 64 words from SCR to OUT+216
    mov.l   L_scr, r1
    mov     r15, r2
    add     #127, r2
    add     #89, r2             ! OUT + 216
    mov     #64, r3
2:  mov.l   @r1+, r0
    mov.l   r0, @r2
    add     #4, r2
    dt      r3
    bf      2b
    mov.l   L_save2, r1
    mov.l   @r1, r0
    lds     r0, pr
    rts
    nop
    .align 2
L_scr:   .long SCR
L_save2: .long SAVE

    ! ---- simulator driver: read cases from stdin, write results to stdout ----
    .align 2
    .global _start
_start:
loop:
    mov     #3, r4              ! SYS_read(0, CASE, CASE_BYTES)
    mov     #0, r5
    mov.l   M_case, r6
    mov.l   M_clen, r7
    trapa   #34
    mov.l   M_clen, r1
    cmp/eq  r1, r0
    bf      done
    mov.l   M_run, r1
    jsr     @r1
    nop
    mov     #4, r4              ! SYS_write(1, OUT, OUT_BYTES)
    mov     #1, r5
    mov.l   M_out, r6
    mov.l   M_olen, r7
    trapa   #34
    bra     loop
    nop
done:
    mov     #1, r4              ! SYS_exit(0)
    mov     #0, r5
    trapa   #34
    nop
    .align 2
M_case: .long CASE
M_out:  .long OUT
M_clen: .long CASE_BYTES
M_olen: .long OUT_BYTES
M_run:  .long run_case
