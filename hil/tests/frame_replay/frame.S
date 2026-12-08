/* The captured frame, built in: FRAME_VRAM (8 MB, the 64-bit layout) and FRAME_REGS. */
    .section .rodata
    .balign 32
    .global _frame_vram
_frame_vram:
    .incbin FRAME_VRAM
    .balign 32
    .global _frame_regs
_frame_regs:
    .incbin FRAME_REGS
