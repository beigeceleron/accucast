/* arm_strb's sound CPU side: byte stores (STRB) into the register block. MADRS k
 * (0x803200 + 4k, all 16 bits kept) is set to the preset (sound RAM 0x1F80) with a word store, then the byte 0xA5 + k
 * is stored at its byte k; slot 0's +0x24 (DISDL, DIPAN) gets the preset then the byte
 * 0x0F at +0x25 (DISDL's byte); the byte loads (LDRB) of MADRS 4 = 0x1234 at each lane go
 * to sound RAM 0x1F00-0x1F0C. Then MCIPD bit 5 to the SH-4. */
        .text
        .global _start
_start: b       start
        .rept   7
        b       .
        .endr
start:  ldr     r0, =0x803200
        ldr     r1, =0x1F80
        ldr     r1, [r1]                    /* the preset, from the SH-4 */
        mov     r3, #0
1:      str     r1, [r0, r3, lsl #2]        /* MADRS k = 0 */
        add     r2, r3, #0xA5
        add     r4, r0, r3, lsl #2
        strb    r2, [r4, r3]                /* byte k of MADRS k */
        add     r3, r3, #1
        cmp     r3, #4
        bne     1b
        ldr     r0, =0x800024
        str     r1, [r0]
        mov     r2, #0x0F
        strb    r2, [r0, #1]                /* DISDL's byte */
        ldr     r0, =0x803210               /* MADRS 4 */
        ldr     r2, =0x1234
        str     r2, [r0]
        ldr     r5, =0x1F00
        mov     r3, #0
2:      ldrb    r2, [r0, r3]
        str     r2, [r5, r3, lsl #2]
        add     r3, r3, #1
        cmp     r3, #4
        bne     2b
        ldr     r0, =0x8028B8               /* MCIPD: bit 5 */
        mov     r1, #0x20
        str     r1, [r0]
        b       .
        .ltorg
