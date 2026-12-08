/* aica_line's sound CPU side: k NOPs (k at 0x10000), then MCIPD bit 5 (the interrupt to
 * the SH-4), then nothing. */
        .text
        .global _start
_start: ldr     r2, =0x10000
        ldr     r2, [r2]
        ldr     r0, =0x8028B8
        mov     r1, #0x20
        ldr     pc, [pc, r2, lsl #2]
        nop
        .word   k0, k1, k2, k3, k4, k5, k6, k7
k7:     nop
k6:     nop
k5:     nop
k4:     nop
k3:     nop
k2:     nop
k1:     nop
k0:     str     r1, [r0]
        b       .
        .ltorg
