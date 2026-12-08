/* arm_fiq_pulse's sound CPU side: when, after a request appears, the FIQ line can be
 * caught. For k = 0..255 and four tries each: SCIPD bit 5 is set (enabled, nothing in
 * service), k NOPs run with FIQ masked (8 clocks each), then FIQ is unmasked for 4 NOPs.
 * The byte at 0x3000 + 4k + try is 1 if the FIQ was taken in that window, and the byte at
 * 0x3400 + 4k + try if it was taken during the 64 NOPs after (a late pulse, or a held
 * line). 1 at 0x2200 when done. */
        .text
        .global _start
_start: b       start
        .rept   6
        b       .
        .endr
        b       fiq

#define COMMON  0x802800
#define SCIEB   0x9C
#define SCIPD   0xA0
#define SCIRE   0xA4
#define SCILV0  0xA8
#define M       0x504

start:  ldr     r10, =COMMON
        ldr     r4, =0x2100
        mov     r0, #0
        str     r0, [r10, #SCIEB]
        ldr     r0, =0x7FF
        str     r0, [r10, #SCIRE]
        mov     r0, #1
        str     r0, [r10, #M]
        mov     r0, #0x20
        str     r0, [r10, #SCILV0]      /* bit 5: level 1 */
        str     r0, [r10, #SCIEB]
        mov     r6, #0                  /* k */
1:      mov     r7, #0                  /* try */
2:      mov     r0, #0x20
        str     r0, [r10, #SCIRE]       /* nothing pending, nothing in service */
        mov     r0, #1
        str     r0, [r10, #M]
        mov     r0, #0
        str     r0, [r4]
        mov     r2, #300                /* settle: about 9600 clocks */
3:      subs    r2, r2, #1
        bne     3b
        mov     r0, #0x20
        str     r0, [r10, #SCIPD]       /* the request */
        rsb     r1, r6, #255
        add     pc, pc, r1, lsl #2      /* into the sled: k NOPs */
        nop
        .rept   255
        nop
        .endr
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
        add     r1, r1, #0x3000
        strb    r0, [r1]
        mov     r0, #0
        str     r0, [r4]
        mrs     r0, cpsr
        bic     r0, r0, #0x40
        msr     cpsr_all, r0
        .rept   64
        nop
        .endr
        mrs     r0, cpsr
        orr     r0, r0, #0x40
        msr     cpsr_all, r0
        ldr     r0, [r4]
        strb    r0, [r1, #0x400]
        add     r7, r7, #1
        cmp     r7, #4
        bne     2b
        add     r6, r6, #1
        cmp     r6, #256
        bne     1b
        mov     r0, #0
        str     r0, [r10, #SCIEB]
        ldr     r0, =0x7FF
        str     r0, [r10, #SCIRE]
        mov     r0, #1
        str     r0, [r10, #M]
        ldr     r0, =0x2200
        str     r0, [r0]                /* nonzero: done */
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
