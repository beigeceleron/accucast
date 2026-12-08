/* slot_mixs's sound CPU side. Parameters at 0x10000: the slot, the word that keys it on
 * (written to its +0x00), the register address to watch. Waits for a sample edge (SCIPD
 * bit 10, polled), keys the slot on, then reads the register 256 times, one LDR and one
 * STR each (36 clocks: LDR 20, STR 16), into 0x11000 on; 1 at 0x10200 when done. */
        .text
        .global _start
_start: ldr     r10, =0x800000
        ldr     r8, =0x802800
        ldr     r2, =0x10000
        ldr     r3, [r2]
        add     r11, r10, r3, lsl #7    /* the slot's registers */
        ldr     r4, [r2, #4]            /* key-on word */
        ldr     r7, [r2, #8]            /* register to watch */
        ldr     r9, =0x11000
        mov     r0, r3, lsl #8          /* MSLC: the monitor shows this slot */
        str     r0, [r8, #0x0C]
        mov     r0, #0x400
        str     r0, [r8, #0xA4]         /* SCIRE: sample */
1:      ldr     r1, [r8, #0xA0]
        tst     r1, #0x400
        beq     1b
        str     r4, [r11]               /* key on */
        .rept   256
        ldr     r0, [r7]
        str     r0, [r9], #4
        .endr
        mov     r0, #1
        ldr     r1, =0x10200
        str     r0, [r1]
        b       .
        .ltorg
