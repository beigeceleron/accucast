/* void hil_call_case(uint32_t run_addr);
 *
 * Calls refsim's run_case (assembled for the console, at 0xACE00000), which uses
 * every register, replaces r15, and leaves FPSCR, the FP banks, GBR, MACH/MACL and
 * PR as the test case dictates. This saves everything KallistiOS's C code depends
 * on in hil_save (words: r8-r15 0..7, pr 8, gbr 9, fpscr 10, fpul 11, mach 12,
 * macl 13, FR bank 16..31, XF bank 32..47) and restores it afterwards.
 */
    .text
    .align 2
    .global _hil_call_case
_hil_call_case:
    mov.l   L_save, r5
    mov.l   r8,  @(0,r5)
    mov.l   r9,  @(4,r5)
    mov.l   r10, @(8,r5)
    mov.l   r11, @(12,r5)
    mov.l   r12, @(16,r5)
    mov.l   r13, @(20,r5)
    mov.l   r14, @(24,r5)
    mov.l   r15, @(28,r5)
    sts     pr, r0
    mov.l   r0, @(32,r5)
    stc     gbr, r0
    mov.l   r0, @(36,r5)
    sts     fpscr, r0
    mov.l   r0, @(40,r5)
    sts     fpul, r0
    mov.l   r0, @(44,r5)
    sts     mach, r0
    mov.l   r0, @(48,r5)
    sts     macl, r0
    mov.l   r0, @(52,r5)
    mov     #0, r0
    lds     r0, fpscr           ! FR = SZ = PR = 0 for the bank saves
    mov     r5, r1
    add     #127, r1
    add     #65, r1             ! r5 + 192 = end of the XF area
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

    jsr     @r4
    nop

    ! back from the case: restore the banks first, with FPSCR cleared
    mov.l   L_save, r5
    mov     #0, r0
    lds     r0, fpscr
    mov     r5, r1
    add     #64, r1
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
    mov.l   @(36,r5), r0
    ldc     r0, gbr
    mov.l   @(48,r5), r0
    lds     r0, mach
    mov.l   @(52,r5), r0
    lds     r0, macl
    mov.l   @(44,r5), r0
    lds     r0, fpul
    mov.l   @(40,r5), r0
    lds     r0, fpscr
    mov.l   @(32,r5), r0
    lds     r0, pr
    mov.l   @(0,r5), r8
    mov.l   @(4,r5), r9
    mov.l   @(8,r5), r10
    mov.l   @(12,r5), r11
    mov.l   @(16,r5), r12
    mov.l   @(20,r5), r13
    mov.l   @(24,r5), r14
    mov.l   @(28,r5), r15
    rts
    nop

    .align 2
L_save: .long _hil_save
