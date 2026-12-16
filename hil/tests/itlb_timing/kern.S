! itlb_timing's code. Loops: r4 = address, r5 = count, r6 = value (or step).
    .text

! One hop of a ring of jumps: copied to each place in the ring, the address of the next
! hop written at _stub_lit. r5 counts hops; the last returns.
    .align 5
    .globl _stub, _stub_lit, _stub_end
_stub:
    dt      r5
    bt      9f
    mov.l   1f,r1
    jmp     @r1
    nop
    .align 2
_stub_lit:
1:  .long   0
9:  rts
    nop
_stub_end:

    .align 5
    .globl _k_nop
_k_nop:
1:  nop
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_nop2
_k_nop2:
1:  nop
    nop
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ldtlb
_k_ldtlb:
1:  ldtlb
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ldtlb_nop
_k_ldtlb_nop:
1:  ldtlb
    nop
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ldtlb_ld
_k_ldtlb_ld:
1:  ldtlb
    mov.l   @r4,r0
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_nop_ld
_k_nop_ld:
1:  nop
    mov.l   @r4,r0
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ld
_k_ld:
1:  mov.l   @r4,r0
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_ld_use
_k_ld_use:
1:  mov.l   @r4,r0
    add     r0,r1
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st
_k_st:
1:  mov.l   r6,@r4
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
    .globl _k_ocbp
_k_ocbp:
1:  ocbp    @r4
    add     r6,r4
    dt      r5
    bf      1b
    rts
    nop

! Empty the ITLB (entry in address bits 9:8). Run from P2.
    .align 5
    .globl _k_itlb_clear
_k_itlb_clear:
    mov.l   1f,r1
    mov     #0,r0
    mov.l   r0,@r1
    add     #127,r1
    add     #127,r1
    add     #2,r1
    mov.l   r0,@r1
    add     #127,r1
    add     #127,r1
    add     #2,r1
    mov.l   r0,@r1
    add     #127,r1
    add     #127,r1
    add     #2,r1
    mov.l   r0,@r1
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    nop
    rts
    nop
    .align 2
1:  .long   0xF2000000

! Loops with K single-cycle instructions (ADD #1,R2, which do not pair with each other)
! after one access: r4 = address, r5 = count, r6 = value.
    .macro  loop name, first, k, use
    .align 5
    .globl  _\name
_\name:
1:  \first
    .rept   \k
    add     #1,r2
    .endr
    .if \use
    add     r0,r1
    .endif
    dt      r5
    bf      1b
    rts
    nop
    .endm

    loop    k_ld_a1, "mov.l @r4,r0", 1, 0
    loop    k_ld_a2, "mov.l @r4,r0", 2, 0
    loop    k_ld_a4, "mov.l @r4,r0", 4, 0
    loop    k_ld_a8, "mov.l @r4,r0", 8, 0
    loop    k_ld_a16, "mov.l @r4,r0", 16, 0
    loop    k_ld_a1_use, "mov.l @r4,r0", 1, 1
    loop    k_ld_a2_use, "mov.l @r4,r0", 2, 1
    loop    k_ld_a4_use, "mov.l @r4,r0", 4, 1
    loop    k_ld_a8_use, "mov.l @r4,r0", 8, 1
    loop    k_ld_a16_use, "mov.l @r4,r0", 16, 1
    loop    k_ld_a24_use, "mov.l @r4,r0", 24, 1
    loop    k_st_a1, "mov.l r6,@r4", 1, 0
    loop    k_st_a2, "mov.l r6,@r4", 2, 0
    loop    k_st_a4, "mov.l r6,@r4", 4, 0
    loop    k_st_a8, "mov.l r6,@r4", 8, 0
    loop    k_st_a16, "mov.l r6,@r4", 16, 0
    loop    k_ldtlb_a1, "ldtlb", 1, 0
    loop    k_ldtlb_a2, "ldtlb", 2, 0
    loop    k_ldtlb_a3, "ldtlb", 3, 0
    loop    k_ldtlb_a4, "ldtlb", 4, 0
    loop    k_nop_a1, "nop", 1, 0
    loop    k_nop_a2, "nop", 2, 0
    loop    k_nop_a3, "nop", 3, 0
    loop    k_nop_a4, "nop", 4, 0

    .align 5
    .globl _k_ldtlb2
_k_ldtlb2:
1:  ldtlb
    ldtlb
    dt      r5
    bf      1b
    rts
    nop

! An array access, then a load of a cached word (r6 its address).
    .align 5
    .globl _k_ld_then_ram
_k_ld_then_ram:
1:  mov.l   @r4,r0
    mov.l   @r6,r3
    dt      r5
    bf      1b
    rts
    nop

    .align 5
    .globl _k_st_then_ram
_k_st_then_ram:
1:  mov.l   r0,@r4
    mov.l   @r6,r3
    dt      r5
    bf      1b
    rts
    nop

! A vector table of our own (VBR): a TLB miss (0x400) loads the UTLB entry URC names with
! PTEH as the CPU set it and PTEL from _miss_ptel, counts in _miss_count, and returns to
! the access. 0x100 and 0x600 count in _other_count and return past the instruction
! (they should not happen).
    .align 10
    .globl _vbr_table
_vbr_table:
    .org    _vbr_table + 0x100
    mov.l   v_other,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    stc     spc,r0
    add     #2,r0
    ldc     r0,spc
    rte
    nop
    .align 2
v_other: .long _other_count
    .org    _vbr_table + 0x400
    mov.l   v_ptel,r1
    mov.l   @r1,r0
    mov.l   v_ptelreg,r1
    mov.l   r0,@r1
    ldtlb
    mov.l   v_count,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    rte
    nop
    .align 2
v_ptel: .long _miss_ptel
v_ptelreg: .long 0xFF000004
v_count: .long _miss_count
    .org    _vbr_table + 0x600
    mov.l   v_other6,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    rte
    nop
    .align 2
v_other6: .long _other_count

! r4 = the table, r5 = what to call, r6 its first argument: call it with VBR = the table,
! then put VBR back.
    .align 5
    .globl _with_vbr
_with_vbr:
    sts.l   pr,@-r15
    stc     vbr,r7
    mov.l   r7,@-r15
    ldc     r4,vbr
    mov     r6,r4
    jsr     @r5
    mov     #1,r5
    mov.l   @r15+,r7
    ldc     r7,vbr
    lds.l   @r15+,pr
    rts
    nop
