/* A bare-metal "display list player" for accucast-core's SH-4 core (no KOS, no OS).
 *
 * Loaded at 0x8C001000 (cached RAM). Data it reads, written by the host:
 *   REGS   0x8C100000: u32 count, then count pairs (offset from 0xA05F8000, value)
 *   LIST   0x8C200000: u32 count of 32-byte chunks, then the TA parameter words
 * It writes the register table, starts a list (TA_LIST_INIT), sends each chunk
 * through Store Queue 0 to the TA FIFO (0x10000000) with PREF, writes
 * STARTRENDER, waits for the render-done bit in ISTNRM, and parks at `done`.
 */
    .set PVR,        0xA05F8000
    .set ISTNRM,     0xA05F6900
    .set REGS,       0x8C100000
    .set LIST,       0x8C200000
    .set SQBASE,     0xE0000000
    .set QACR0,      0xFF000038
    .set LIST_INIT,  0x144
    .set STARTRENDER, 0x014

    .text
    .align 2
    .global _start
_start:
    mov.l   L_pvr, r4
    mov.l   L_regs, r5
    mov.l   @r5+, r6            ! pair count
1:  mov.l   @r5+, r0            ! register offset
    mov.l   @r5+, r1            ! value
    mov.l   r1, @(r0,r4)
    dt      r6
    bf      1b

    mov.l   L_listinit, r0      ! TA_LIST_INIT = 0x80000000
    mov     #1, r1
    rotr    r1                  ! 0x80000000
    mov.l   r1, @(r0,r4)

    mov.l   L_qacr0, r2         ! QACR0: bits 4:2 = 4 selects 0x10000000
    mov     #0x10, r1
    mov.l   r1, @r2

    mov.l   L_list, r5
    mov.l   @r5+, r6            ! chunk count
    mov.l   L_sq, r7
2:  mov     r7, r3
    mov     #8, r8
3:  mov.l   @r5+, r0
    mov.l   r0, @r3
    add     #4, r3
    dt      r8
    bf      3b
    pref    @r7                 ! flush SQ0 to the TA FIFO
    dt      r6
    bf      2b

    mov.l   L_start, r0         ! STARTRENDER
    mov     #1, r1
    mov.l   r1, @(r0,r4)

    mov.l   L_istnrm, r2
4:  mov.l   @r2, r0             ! wait for render-done (ISTNRM bit 2)
    tst     #4, r0
    bt      4b
    .global done
done:
    bra     done
    nop

    .align 2
L_pvr:      .long PVR
L_regs:     .long REGS
L_list:     .long LIST
L_sq:       .long SQBASE
L_qacr0:    .long QACR0
L_istnrm:   .long ISTNRM
L_listinit: .long LIST_INIT
L_start:    .long STARTRENDER
