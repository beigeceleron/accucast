/* arm_strb: what the sound CPU's byte stores and loads do to the register block (the
 * SH-4's byte writes are bus garbage, hil/tests/aica_bus; the sound CPU's were not
 * measured). arm.S runs once; then
 *  B <preset> <k> <MADRS k>     after a word of the preset and the byte 0xA5 + k at byte k
 *  D <preset> <slot 0 +0x24>    after a word of the preset and the byte 0x0F at +0x25
 *  L <preset> <k> <byte loaded> LDRB of MADRS 4 (0x1234) at byte k
 * for presets 0 and 0x7777 (what the other byte keeps), three runs of each. Ends by
 * rebooting. */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define ISTEXT R32(0xA05F6904u)
#define CYC R32(0xFF100008u)

__asm__(".section .rodata\n.balign 4\n.global _arm_bin\n_arm_bin:\n.incbin \"arm.bin\"\n"
        ".global _arm_bin_end\n_arm_bin_end:\n.text\n");
extern const uint32_t arm_bin[], arm_bin_end[];

static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }
static void hold(int h) {
    drain();
    uint32_t v = R32(REG(0x2C00));
    R32(REG(0x2C00)) = (v & ~1u) | (h ? 1u : 0u);
    drain();
}

int main(void) {
    spu_disable();
    hold(1);
    R32(REG(0x289C)) = 0;
    R32(REG(0x28B4)) = 0;
    R32(REG(0x28BC)) = 0x7FF;
    drain();
    for(const uint32_t *p = arm_bin; p < arm_bin_end; p++) wr(4 * (p - arm_bin), *p);
    drain();
    for(int rep = 0; rep < 6; rep++) {
        unsigned preset = rep & 1 ? 0x7777 : 0;
        wr(0x1F80, preset);
        drain();
        int old = irq_disable();
        R32(REG(0x28B4)) = 0x20;
        drain();
        uint32_t c0 = CYC;
        hold(0);
        while(!(ISTEXT & 2) && CYC - c0 < (1u << 28)) {}
        hold(1);
        R32(REG(0x28B4)) = 0;
        R32(REG(0x28BC)) = 0x20;
        drain();
        irq_restore(old);
        for(int k = 0; k < 4; k++) { drain(); printf("B %04x %d %04lx\n", preset, k, (unsigned long)(R32(REG(0x3200 + 4 * k)) & 0xFFFF)); }
        drain(); printf("D %04x %04lx\n", preset, (unsigned long)(R32(REG(0x24)) & 0xFFFF));
        for(int k = 0; k < 4; k++) { drain(); printf("L %04x %d %02lx\n", preset, k, (unsigned long)(R32(ARAM(0x1F00 + 4 * k)) & 0xFF)); }
    }
    printf("T done\n");
    fflush(stdout);
    thd_sleep(300);
    arch_reboot();
    return 0;
}
