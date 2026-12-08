/* arm_fiq_ack's sound CPU side: what lets the FIQ line down and up again. The SH-4 puts
 * an experiment's number at 0x10000 and lets the CPU out of reset; the experiment starts
 * with nothing pending and nothing acknowledged (SCIRE, M), raises SCIPD bit 5 (enabled,
 * level 1), waits, then runs its steps four times; W is a look at the line (FIQ unmasked
 * for 4 NOPs after 64 NOPs' wait; the handler counts and masks FIQ in the SPSR). Each look
 * stores a byte, from 0x11000 + 16 * try. Each step adds 1 to 0x10110; the handler keeps
 * its count at 0x10100 and its return address at 0x10104. 1 at 0x10200 when done. */
        .text
        .global _start
_start: b       start
        .rept   6
        b       .
        .endr
        b       fiq

        .equ    COMMON, 0x802800        /* r10 */
        .equ    SCIEB, 0x9C
        .equ    SCIPD, 0xA0
        .equ    SCIRE, 0xA4
        .equ    SCILV0, 0xA8
        .equ    TIMA, 0x90
        .equ    L, 0x500
        .equ    M, 0x504

        .macro  WR off, val             /* val below 0x1000 */
        mov     r0, #(\val & 0xFF)
        orr     r0, r0, #(\val & 0xF00)
        str     r0, [r10, #\off]
        .endm
        .macro  STEP
        ldr     r0, [r4, #0x10]
        add     r0, r0, #1
        str     r0, [r4, #0x10]
        .endm
        .macro  W
        STEP
        .rept   64
        nop
        .endr
        mov     r0, #0
        str     r0, [r4]
        mrs     r0, cpsr
        bic     r0, r0, #0x40
        msr     cpsr_all, r0
        nop
        nop
        nop
        nop
        mrs     r0, cpsr
        orr     r0, r0, #0x40
        msr     cpsr_all, r0
        ldr     r0, [r4]
        strb    r0, [r11], #1
        .endm
        .macro  RL                      /* read L */
        STEP
        ldr     r0, [r10, #L]
        .endm
        .macro  RP                      /* read SCIPD */
        STEP
        ldr     r0, [r10, #SCIPD]
        .endm
        .macro  MM                      /* write M */
        STEP
        WR      M, 1
        .endm
        .macro  N64
        .rept   64
        nop
        .endr
        .endm
        .macro  EXP n, steps            /* four tries of an experiment */
        mov     r7, #0
1:      mov     r11, #0x11000
        add     r11, r11, r7, lsl #4
        WR      SCIEB, 0x60
        WR      SCIRE, 0x7FF
        WR      M, 1
        mov     r2, #300
3:      subs    r2, r2, #1
        bne     3b
        WR      SCIPD, 0x20
        .rept   64
        nop
        .endr
        \steps
        add     r7, r7, #1
        cmp     r7, #4
        bne     1b
        b       done
        .ltorg
        .endm

start:  ldr     r10, =COMMON
        ldr     r4, =0x10100
        mov     r0, #0
        str     r0, [r4]
        str     r0, [r4, #4]
        str     r0, [r4, #0x10]
        WR      SCILV0, 0x60            /* bits 5 and 6: level 1 */
        ldr     r0, =0x10000
        ldr     r0, [r0]
        add     pc, pc, r0, lsl #2
        nop
        b       e0
        b       e1
        b       e2
        b       e3
        b       e4
        b       e5
        b       e6
        b       e7
        b       e8
        b       e9
        b       e10
        b       e11

done:   WR      SCIEB, 0
        WR      SCIRE, 0x7FF
        WR      M, 1
        ldr     r0, =0x10200
        str     r0, [r0]
        b       .
        .ltorg
e0:     EXP     0, "MM; W; RL; MM; W"
e1:     EXP     1, "W; RL; MM; W"
e2:     EXP     2, "MM; W; RL; W; MM; W"
e3:     EXP     3, "W; RL; MM; RL; W"
e4:     EXP     4, "MM; W; MM; W"
e5:     EXP     5, "W; MM; W"
e6:     EXP     6, "W; RL; N64; MM; W"
e7:     EXP     7, "W; RL; MM; RP; W"
e8:     EXP     8, "RP; W; RL; W"
e9:     EXP     9, "RL; WR SCIEB, 0; WR SCIEB, 0x60; W; MM; W"
e10:     EXP     10, "RL; WR SCIRE, 0x20; W; WR SCIPD, 0x20; W; MM; W"
e11:     EXP     11, "W; W; RL; MM; W"

fiq:    ldr     r8, =0x10100
        ldr     r9, [r8]
        add     r9, r9, #1
        str     r9, [r8]
        str     lr, [r8, #4]
        mrs     r9, spsr
        orr     r9, r9, #0x40
        msr     spsr_all, r9
        subs    pc, lr, #4
        .ltorg
