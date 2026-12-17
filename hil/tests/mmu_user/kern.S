! mmu_user: user-mode code under the MMU, and back.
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

! A vector table of our own. 0x100 (every exception here: TRAPA, the protection
! violations, an address error): note EXPEVT and TEA, count, and go back to privileged
! mode where _user_call left off. 0x400 (a TLB miss: none is expected): counted, back the
! same way. 0x600: counted, returns.
    .align 10
    .globl _vbr_user
_vbr_user:
    .org    _vbr_user + 0x100
    mov.l   v_expevt,r1
    mov.l   @r1,r0
    mov.l   v_last,r1
    mov.l   r0,@r1
    mov.l   v_tea,r1
    mov.l   @r1,r0
    mov.l   v_lasttea,r1
    mov.l   r0,@r1
    mov.l   v_count,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    mov.l   v_psr,r1
    mov.l   @r1,r0
    ldc     r0,ssr
    mov.l   v_ppc,r1
    mov.l   @r1,r0
    ldc     r0,spc
    rte
    nop
    .align 2
v_expevt: .long 0xFF000024
v_tea: .long 0xFF00000C
v_last: .long _last_code
v_lasttea: .long _last_tea
v_count: .long _exc_count
v_psr: .long _priv_sr
v_ppc: .long _priv_pc
    .org    _vbr_user + 0x400
    mov.l   w_miss,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    mov.l   w_psr,r1
    mov.l   @r1,r0
    ldc     r0,ssr
    mov.l   w_ppc,r1
    mov.l   @r1,r0
    ldc     r0,spc
    rte
    nop
    .align 2
w_miss: .long _miss_count
w_psr: .long _priv_sr
w_ppc: .long _priv_pc
    .org    _vbr_user + 0x600
    mov.l   w_irq,r1
    mov.l   @r1,r0
    add     #1,r0
    mov.l   r0,@r1
    rte
    nop
    .align 2
w_irq: .long _irq_count

! r4 = the table, r5 = the user code's address, r6 its R4. Runs it with SR ANDed with
! _rte_mask (0x8FFFFFFF: user mode, RB and BL clear; 0xCFFFFFFF: privileged mode, RB and
! BL clear) until its first exception, then returns.
    .align 5
    .globl _user_call
_user_call:
    sts.l   pr,@-r15
    stc     vbr,r7
    mov.l   r7,@-r15
    ldc     r4,vbr
    stc     sr,r0
    mov.l   u_psr,r1
    mov.l   r0,@r1
    mova    2f,r0
    mov.l   u_ppc,r1
    mov.l   r0,@r1
    stc     sr,r0
    mov.l   u_mask,r1
    mov.l   @r1,r1
    and     r1,r0
    ldc     r0,ssr
    ldc     r5,spc
    mov     r6,r4
    rte
    nop
    .align 2
2:  mov.l   @r15+,r7
    ldc     r7,vbr
    lds.l   @r15+,pr
    rts
    nop
    .align 2
u_psr: .long _priv_sr
u_ppc: .long _priv_pc
u_mask: .long _rte_mask
