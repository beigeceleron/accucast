! mmu_detail's fixed code: r4 = address, r5 = count, r6 = value (or step).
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

    .align 5
    .globl _k_ld
_k_ld:
1:  mov.l   @r4,r0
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

! A vector table of our own (VBR). 0x400 (TLB miss): PTEL from _miss_ptel, LDTLB, return
! to the access. 0x100 (anything else): note EXPEVT, return past the instruction. 0x600:
! counted, returns.
    .align 10
    .globl _vbr_table
_vbr_table:
    .org    _vbr_table + 0x100
    mov.l   v_other,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    mov.l   v_expevt,r1
    mov.l   @r1,r0
    mov.l   v_last,r1
    mov.l   r0,@r1
    stc     spc,r0
    add     #2,r0
    ldc     r0,spc
    rte
    nop
    .align 2
v_other: .long _other_count
v_expevt: .long 0xFF000024
v_last: .long _other_code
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
    mov.l   v_irq,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    rte
    nop
    .align 2
v_irq: .long _irq_count

! r4 = the table, r5 = what to call, r6 its first argument (r5 = 1, r6 kept).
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
