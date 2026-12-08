! mmu_timing's measured loops. Each: r4 = address, r5 = count, r6 = step (or a second
! address). Position independent and no longer than a cache line, each on its own line.
    .text

    .align 5
    .globl _k_ld
_k_ld:
1:  mov.l   @r4,r0
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st
_k_st:
1:  mov.l   r0,@r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ld2
_k_ld2:
1:  mov.l   @r4,r0
    mov.l   @r6,r1
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ldb
_k_ldb:
1:  mov.b   @r4,r0
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_pref
_k_pref:
1:  pref    @r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ocbp
_k_ocbp:
1:  ocbp    @r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ocbwb
_k_ocbwb:
1:  ocbwb   @r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_movca
_k_movca:
1:  movca.l r0,@r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_sq
_k_sq:
1:  mov.l   r0,@r4
    mov.l   r0,@(4,r4)
    mov.l   r0,@(8,r4)
    mov.l   r0,@(12,r4)
    mov.l   r0,@(16,r4)
    mov.l   r0,@(20,r4)
    mov.l   r0,@(24,r4)
    mov.l   r0,@(28,r4)
    pref    @r4
    add     #32,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_none
_k_none:
1:  nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_n1
_k_st_n1:
1:  mov.l   r0,@r4
    nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_n2
_k_st_n2:
1:  mov.l   r0,@r4
    nop
    nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_n4
_k_st_n4:
1:  mov.l   r0,@r4
    nop
    nop
    nop
    nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_n8
_k_st_n8:
1:  mov.l   r0,@r4
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_n16
_k_st_n16:
1:  mov.l   r0,@r4
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ld_n4
_k_ld_n4:
1:  mov.l   @r4,r0
    nop
    nop
    nop
    nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ld_n16
_k_ld_n16:
1:  mov.l   @r4,r0
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_ld
_k_st_ld:
1:  mov.l   r0,@r4
    mov.l   @r4,r1
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_st4
_k_st_st4:
1:  mov.l   r0,@r4
    mov.l   r0,@(4,r4)
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_st28
_k_st_st28:
1:  mov.l   r0,@r4
    mov.l   r0,@(28,r4)
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_other
_k_st_other:
1:  mov.l   r0,@r4
    mov.l   @r7,r1
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ld_st
_k_ld_st:
1:  mov.l   @r4,r1
    mov.l   r0,@r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop
