/* slot_filter's sound CPU side. Parameters at 0x10000: the slot, its key-on word, the
 * samples to log N, the sample to key off at K, the key-off word, and a delay D (loop
 * passes of 8 clocks after each edge is seen, before the reads). At a sample edge (SCIPD
 * bit 10, polled) it keys the slot on; then at each of the next N edges it reads MIXS0
 * (high, low), CA and EG/LP/SGC (the monitor shows the slot) into 0x11000 on, two words a
 * sample: high << 16 | low, CA << 16 | EG. At edge K it writes the key-off word. 1 at
 * 0x10200 when done. */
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
        ldr     r13, [r2, #20]          /* D */
        ldr     r9, =0x11000
        ldr     r7, =0x804500
        mov     r0, r3, lsl #8
        str     r0, [r8, #0x0C]         /* MSLC */
        mov     r3, #0x400
        str     r3, [r8, #0xA4]
1:      ldr     r1, [r8, #0xA0]
        tst     r1, #0x400
        beq     1b
        str     r4, [r11]               /* key on */
        mov     r2, #0                  /* sample count */
next:   str     r3, [r8, #0xA4]         /* SCIRE: sample */
2:      ldr     r1, [r8, #0xA0]
        tst     r1, #0x400
        beq     2b
        movs    r1, r13
3:      subne   r1, r1, #1
        cmp     r1, #0
        bne     3b
        ldr     r0, [r7, #4]            /* MIXS0 high */
        ldr     r1, [r7]                /* MIXS0 low */
        orr     r0, r1, r0, lsl #16
        str     r0, [r9], #4
        ldr     r0, [r8, #0x14]         /* CA */
        ldr     r1, [r8, #0x10]         /* EG */
        orr     r0, r1, r0, lsl #16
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
