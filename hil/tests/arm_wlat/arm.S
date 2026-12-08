/* arm_wlat's sound CPU side: how soon a register write acts. For k = 0..4 and four tries:
 * (a) SCIPD bit 5 is raised (enabled, nothing pending or acknowledged before), k NOPs
 * (8 clocks each), L is read, then after 64 NOPs FIQ is unmasked for 4: the FIQ is taken
 * if the read of L came before the request acted (so did not acknowledge it).
 * (b) the same with M written instead, a request pending and acknowledged before.
 * Bytes at 0x11000 + 4k + try (a) and 0x11400 + 4k + try (b); 1 at 0x10200 when done. */
        .text
        .global _start
_start: b       start
        .rept   6
        b       .
        .endr
        b       fiq

        .equ    COMMON, 0x802800
        .equ    SCIEB, 0x9C
        .equ    SCIPD, 0xA0
        .equ    SCIRE, 0xA4
        .equ    SCILV0, 0xA8
        .equ    L, 0x500
        .equ    M, 0x504

        .macro  WR off, val
        mov     r0, #(\val & 0xFF)
        orr     r0, r0, #(\val & 0xF00)
        str     r0, [r10, #\off]
        .endm
        .macro  SETTLE
        mov     r2, #300
3:      subs    r2, r2, #1
        bne     3b
        .endm
        .macro  WRL off, n              /* write r3 to off, n NOPs, read L */
        str     r3, [r10, #\off]
        .rept   \n
        nop
        .endr
        ldr     r0, [r10, #L]
        .endm
        .macro  CASES off               /* k = r6: 0-4 NOPs between the write and the read */
        ldr     pc, [pc, r6, lsl #2]
        nop
        .word   10f, 11f, 12f, 13f, 14f
10:     WRL     \off, 0
        b       19f
11:     WRL     \off, 1
        b       19f
12:     WRL     \off, 2
        b       19f
13:     WRL     \off, 3
        b       19f
14:     WRL     \off, 4
19:
        .endm
        .macro  LOOK dst                /* 64 NOPs, then FIQ unmasked for 4; byte to dst */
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
        add     r1, r7, r6, lsl #2
        add     r1, r1, #\dst
        strb    r0, [r1]
        .endm

start:  ldr     r10, =COMMON
        ldr     r4, =0x10100
        WR      SCILV0, 0x20
        WR      SCIEB, 0x20
        mov     r6, #0
1:      mov     r7, #0
2:      WR      SCIRE, 0x7FF            /* (a) */
        WR      M, 1
        SETTLE
        mov     r3, #0x20
        CASES   SCIPD
        LOOK    0x11000
        WR      SCIRE, 0x7FF            /* (b) */
        WR      M, 1
        SETTLE
        WR      SCIPD, 0x20
        SETTLE
        ldr     r0, [r10, #L]
        SETTLE
        mov     r3, #1
        CASES   M
        LOOK    0x11400
        add     r7, r7, #1
        cmp     r7, #4
        bne     2b
        add     r6, r6, #1
        cmp     r6, #5
        bne     1b
        WR      SCIEB, 0
        WR      SCIRE, 0x7FF
        WR      M, 1
        ldr     r0, =0x10200
        str     r0, [r0]
        b       .
        .ltorg

fiq:    ldr     r8, =0x10100
        ldr     r9, [r8]
        add     r9, r9, #1
        str     r9, [r8]
        mrs     r9, spsr
        orr     r9, r9, #0x40
        msr     spsr_all, r9
        subs    pc, lr, #4
        .ltorg
