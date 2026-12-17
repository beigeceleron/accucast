    .text
    .align 5
    .globl _k_ocbwb
_k_ocbwb:
1:  ocbwb   @r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop
