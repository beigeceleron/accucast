/* arm_irq: the sound CPU's interrupt line (arm.S). Two runs:
 *  L <run> <step> <L> <SCIPD> <FIQ taken>   one per step of arm.S
 * The program ends by rebooting the console, not through KOS's exit (probes that exit
 * after the sound CPU ran have left the console hung).
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)
#define STEPS 23

__asm__(".section .rodata\n.balign 4\n.global _arm_bin\n_arm_bin:\n.incbin \"arm.bin\"\n"
        ".global _arm_bin_end\n_arm_bin_end:\n.text\n");
extern const uint32_t arm_bin[], arm_bin_end[];

static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }
static uint32_t rd(uint32_t a) { drain(); return R32(ARAM(a)); }
static void hold(int h) {
    drain();
    uint32_t v = R32(REG(0x2C00));
    R32(REG(0x2C00)) = (v & ~1u) | (h ? 1u : 0u);
    drain();
}
static void quiet(void) {
    drain();
    R32(REG(0x289C)) = 0; drain();
    R32(REG(0x28B4)) = 0; drain();
    R32(REG(0x28A4)) = 0x7FF; drain();
    R32(REG(0x28BC)) = 0x7FF; drain();
}

int main(void) {
    spu_disable();
    hold(1);
    quiet();
    for(const uint32_t *p = arm_bin; p < arm_bin_end; p++) wr(4 * (p - arm_bin), *p);
    for(int run = 0; run < 2; run++) {
        for(int i = 0; i < 3 * STEPS; i++) wr(0x2000 + 4 * i, 0xDEADBEEF);
        wr(0x2200, 0);
        drain();
        hold(0);
        int polls = 0;
        while(rd(0x2200) != 1 && polls < 100000) polls++;
        hold(1);
        quiet();
        if(polls >= 100000) printf("L %d hang\n", run);
        for(int i = 0; i < STEPS; i++)
            printf("L %d %d %08lx %08lx %lu\n", run, i, (unsigned long)rd(0x2000 + 12 * i),
                   (unsigned long)rd(0x2004 + 12 * i), (unsigned long)rd(0x2008 + 12 * i));
    }
    printf("L done\n");
    fflush(stdout);
    thd_sleep(500);
    arch_reboot();
    return 0;
}
