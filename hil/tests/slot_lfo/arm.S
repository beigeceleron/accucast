/* slot_lfo's sound CPU side (slot_eg's, logging MIXS0 in place of CA and EG). Parameters at 0x10000: the slot, its key-on word, the
 * samples to log N, the sample to key off at K, the key-off word, (unused), the word for
 * timer A, and at 0x1001C the delay loop passes between seeing an edge and reading MIXS0. At a sample edge (SCIPD bit 10, polled) it keys the slot on and writes timer A;
 * then at each of the next N edges it logs SCIPD as seen at the edge and MIXS0 (high << 16
 * | low) at 0x40000 on, two words a sample. At edge K it writes the key-off
 * word. 1 at 0x10200 when done. */
        .text
        .global _start
_start: ldr     r10, =0x800000
        ldr     r8, =0x802800
        ldr     r2, =0x10000
        ldr     r3, [r2]
        add     r11, r10, r3, lsl #7
        ldr     r4, [r2, #4]            /* key on */
        ldr     r5, [r2, #8]            /* N */
        ldr     r6, [r2, #12]           /* K */
        ldr     r12, [r2, #16]          /* key off */
        ldr     r13, [r2, #24]          /* timer A */
        ldr     r9, =0x40000
        mov     r0, r3, lsl #8
        str     r0, [r8, #0x0C]         /* MSLC */
        mov     r3, #0x400
        orr     r7, r3, #0x40
        str     r7, [r8, #0xA4]         /* SCIRE: sample, timer A (r7 free after) */
1:      ldr     r1, [r8, #0xA0]
        tst     r1, #0x400
        beq     1b
        str     r4, [r11]               /* key on */
        str     r13, [r8, #0x90]        /* timer A */
        ldr     r13, =0x804500          /* MIXS0 */
        mov     r2, #0
next:   str     r3, [r8, #0xA4]         /* SCIRE: sample */
2:      ldr     r1, [r8, #0xA0]
        tst     r1, #0x400
        beq     2b
        ldr     r0, =0x1001C            /* delay passes before reading MIXS0 */
        ldr     r0, [r0]
3:      subs    r0, r0, #1
        bpl     3b
        ldr     r0, [r13, #4]           /* MIXS0 high */
        ldr     r7, [r13]               /* MIXS0 low */
        str     r1, [r9], #4
        orr     r0, r7, r0, lsl #16
        str     r0, [r9], #4
        cmp     r2, r6
        streq   r12, [r11]              /* key off */
        add     r2, r2, #1
        cmp     r2, r5
        bne     next
        mov     r0, #1
        ldr     r1, =0x10200
        str     r0, [r1]
        b       .
        .ltorg
