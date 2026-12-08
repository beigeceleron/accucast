/* arm_timing's sound CPU side: one timed loop per test. The SH-4 puts the test's
 * number at 0x1F00 and releases the CPU from reset; the CPU runs the test's loop
 * (LOOPS times its body, 16 copies of one instruction) and sets MCIPD bit 5. */
        .text
        .global _start
_start: b       start
        .rept   7
        b       .               /* no exception is expected */
        .endr

#define LOOPS 4096
#define PARAM 0x1F00

start:  ldr     r0, =PARAM
        ldr     r0, [r0]
        ldr     r4, =0x10000    /* RAM data */
        ldr     r5, =0x802800   /* a register to read (VER) */
        ldr     r6, =0x1F0000   /* RAM, far from r4 */
        ldr     r7, =0x803000   /* a register to write (DSP COEF 0) */
        ldr     r1, =0x12345678
        mov     r3, #3
        ldr     r9, =tests
        ldr     pc, [r9, r0, lsl #2]

done:   ldr     r0, =0x8028B8   /* MCIPD: bit 5, the interrupt to the SH-4 */
        mov     r1, #0x20
        str     r1, [r0]
        b       .
        .ltorg

        .macro  TEST name, setup, body
t_\name:
        \setup
        ldr     r12, =LOOPS
1:
        .rept   16
        \body
        .endr
        subs    r12, r12, #1
        bne     1b
        b       done
        .ltorg
        .endm

        TEST    base, "nop", ""
        TEST    mov_reg, "nop", "mov r0, r1"
        TEST    add_imm, "nop", "add r0, r1, #1"
        TEST    add_lsl_imm, "nop", "add r0, r1, r1, lsl #3"
        TEST    add_lsl_reg, "nop", "add r0, r1, r1, lsl r3"
        TEST    cond_fail, "nop", "moveq r0, r1"
        TEST    mul_1, "mov r2, #1", "mul r0, r1, r2"
        TEST    mul_7, "mov r2, #7", "mul r0, r1, r2"
        TEST    mul_ff, "mov r2, #0xFF", "mul r0, r1, r2"
        TEST    mul_ffff, "ldr r2, =0xFFFF", "mul r0, r1, r2"
        TEST    mul_ffffff, "ldr r2, =0xFFFFFF", "mul r0, r1, r2"
        TEST    mul_neg1, "mvn r2, #0", "mul r0, r1, r2"
        TEST    mla_1, "mov r2, #1", "mla r0, r1, r2, r3"
        TEST    mla_ffff, "ldr r2, =0xFFFF", "mla r0, r1, r2, r3"
        TEST    ldr, "nop", "ldr r0, [r4]"
        TEST    ldr_next, "nop", "ldr r0, [r4, #4]!"
        TEST    ldrb, "nop", "ldrb r0, [r4]"
        TEST    str, "nop", "str r0, [r4]"
        TEST    str_next, "nop", "str r0, [r4, #4]!"
        TEST    strb, "nop", "strb r0, [r4]"
        TEST    ldr_far, "nop", "ldr r0, [r6]"
        TEST    ldm1, "nop", "ldmia r4, {r0}"
        TEST    ldm2, "nop", "ldmia r4, {r0-r1}"
        TEST    ldm4, "nop", "ldmia r4, {r0-r3}"
        TEST    ldm8, "nop", "ldmia r4, {r0-r3, r8-r11}"
        TEST    stm1, "nop", "stmia r4, {r0}"
        TEST    stm2, "nop", "stmia r4, {r0-r1}"
        TEST    stm4, "nop", "stmia r4, {r0-r3}"
        TEST    stm8, "nop", "stmia r4, {r0-r3, r8-r11}"
        TEST    swp, "nop", "swp r0, r1, [r4]"
        TEST    ldr_reg, "nop", "ldr r0, [r5]"
        TEST    str_reg, "nop", "str r0, [r7]"
        TEST    b, "nop", "b .+4"
        TEST    bl, "nop", "bl .+4"
        TEST    add_pc, "nop", "add pc, pc, #-4"
        TEST    mrs, "nop", "mrs r0, cpsr"
        TEST    msr, "mrs r1, cpsr", "msr cpsr_all, r1"
        TEST    ldr_pc, "nop", "ldr pc, [pc, #-4]; .word .+4"

        .balign 4
tests:  .word   t_base, t_mov_reg, t_add_imm, t_add_lsl_imm, t_add_lsl_reg, t_cond_fail
        .word   t_mul_1, t_mul_7, t_mul_ff, t_mul_ffff, t_mul_ffffff, t_mul_neg1, t_mla_1, t_mla_ffff
        .word   t_ldr, t_ldr_next, t_ldrb, t_str, t_str_next, t_strb, t_ldr_far
        .word   t_ldm1, t_ldm2, t_ldm4, t_ldm8, t_stm1, t_stm2, t_stm4, t_stm8, t_swp
        .word   t_ldr_reg, t_str_reg, t_b, t_bl, t_add_pc, t_mrs, t_msr, t_ldr_pc
