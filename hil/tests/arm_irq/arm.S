/* arm_irq's sound CPU side: after each step, a record of three words from 0x2000: L
 * (0x802D00), SCIPD, and whether the FIQ line was up (FIQ unmasked for a moment: the
 * handler counts and masks FIQ in the SPSR, so it runs at most once a look). 1 at 0x2200
 * when done. Levels (SCILV0-2): bit 5 -> 2, bit 6 -> 3, bits 7-10 -> 4; from step 14 on
 * bit 5 -> 6, bit 6 -> 1. */
        .text
        .global _start
_start: b       start
        .rept   6
        b       .
        .endr
        b       fiq

#define COMMON  0x802800        /* r10 */
#define SCIEB   0x9C
#define SCIPD   0xA0
#define SCIRE   0xA4
#define SCILV0  0xA8
#define SCILV1  0xAC
#define SCILV2  0xB0
#define TIMA    0x90
#define L       0x500
#define M       0x504

        .macro  WR off, val
        ldr     r0, =\val
        str     r0, [r10, #\off]
        .endm
        .macro  REC                     /* L, SCIPD, FIQ taken in a short window */
        ldr     r0, [r10, #L]
        str     r0, [r11], #4
        ldr     r0, [r10, #SCIPD]
        str     r0, [r11], #4
        mov     r0, #0
        str     r0, [r4]
        mrs     r0, cpsr
        bic     r0, r0, #0x40
        msr     cpsr_all, r0
        .rept   8
        nop
        .endr
        mrs     r0, cpsr
        orr     r0, r0, #0x40
        msr     cpsr_all, r0
        ldr     r0, [r4]
        str     r0, [r11], #4
        .endm
        .macro  TIMER                   /* timer A overflows; wait for SCIPD bit 6 */
        WR      TIMA, 0xFF
        ldr     r2, =50000
9:      ldr     r0, [r10, #SCIPD]
        tst     r0, #0x40
        bne     8f
        subs    r2, r2, #1
        bne     9b
8:
        .endm
        .macro  WAIT10                  /* wait for SCIPD bit 10 (the next sample) */
        ldr     r2, =50000
9:      ldr     r0, [r10, #SCIPD]
        tst     r0, #0x400
        bne     8f
        subs    r2, r2, #1
        bne     9b
8:
        .endm

start:  ldr     r10, =COMMON
        ldr     r11, =0x2000
        ldr     r4, =0x2100
        WR      SCIEB, 0
        WR      SCIRE, 0x7FF
        WR      M, 1
        WR      SCILV0, 0x40
        WR      SCILV1, 0x60
        WR      SCILV2, 0x80
        REC                             /* 0: nothing */
        WR      SCIPD, 0x20
        REC                             /* 1: bit 5 pending, not enabled */
        WR      SCIEB, 0x20
        REC                             /* 2: bit 5 enabled */
        REC                             /* 3: again, no M */
        WR      SCIEB, 0x60
        TIMER
        REC                             /* 4: bit 6 too, no M */
        WR      M, 1
        REC                             /* 5: M */
        WR      SCIRE, 0x20
        REC                             /* 6: bit 5 cleared */
        WR      M, 1
        REC                             /* 7: M */
        WR      SCIRE, 0x40
        REC                             /* 8: bit 6 cleared */
        WR      M, 1
        REC                             /* 9: M, nothing pending */
        WR      SCIPD, 0x20
        REC                             /* 10: bit 5 again, enabled */
        WR      M, 1
        REC                             /* 11: M */
        WR      SCIRE, 0x20
        WR      M, 1
        TIMER
        REC                             /* 12: bit 6 alone */
        WR      SCIPD, 0x20
        REC                             /* 13: then bit 5 */
        WR      SCIEB, 0
        WR      SCIRE, 0x7FF
        WR      M, 1
        WR      SCILV0, 0x00            /* bit 5 -> 6, bit 6 -> 1 */
        WR      SCILV1, 0x20
        WR      SCILV2, 0xA0
        WR      SCIEB, 0x60
        WR      SCIPD, 0x20
        REC                             /* 14: bit 5 (level 6) */
        TIMER
        REC                             /* 15: and bit 6 (level 1), no M */
        WR      M, 1
        REC                             /* 16: M */
        WR      SCIRE, 0x20
        WR      M, 1
        REC                             /* 17: bit 5 cleared, M */
        WR      SCIRE, 0x7FF
        WR      M, 1
        WR      SCIEB, 0x400
        WAIT10
        REC                             /* 18: the sample interrupt */
        WR      SCIEB, 0
        REC                             /* 19: SCIEB cleared, still pending, no M */
        WR      M, 1
        REC                             /* 20: M */
        WR      SCIEB, 0x400
        REC                             /* 21: enabled again, still pending */
        WR      SCIEB, 0
        WR      SCIRE, 0x7FF
        WR      M, 1
        REC                             /* 22: all cleared */
        ldr     r0, =0x2200
        mov     r1, #1
        str     r1, [r0]
        b       .
        .ltorg

fiq:    ldr     r8, =0x2100
        ldr     r9, [r8]
        add     r9, r9, #1
        str     r9, [r8]
        mrs     r9, spsr
        orr     r9, r9, #0x40
        msr     spsr_all, r9
        subs    pc, lr, #4
        .ltorg
