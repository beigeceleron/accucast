/* arm_fiq_ack: what lets the sound CPU's FIQ line down and up again (arm.S).
 *  A <experiment> <try> <looks: 1 if the FIQ was taken>   (experiments: exps.txt)
 *  A <experiment> hang: ...   the CPU did not finish: how far it got
 * Ends by rebooting the console (see arm_irq).
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)
#define EXPS 12

static char out_buf[16384];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))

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
    for(int e = 0; e < EXPS; e++) {
        for(int i = 0; i < 16; i++) wr(0x11000 + 4 * i, 0xEEEEEEEE);
        wr(0x10000, e);
        wr(0x10200, 0);
        drain();
        hold(0);
        int polls = 0;
        while(rd(0x10200) == 0 && polls < 20000) polls++;
        uint32_t c1 = rd(0x10100);
        thd_sleep(20);
        uint32_t c2 = rd(0x10100), step = rd(0x10110), lr = rd(0x10104);
        hold(1);
        quiet();
        for(int t = 0; t < 4; t++) {
            printf("A %d %d", e, t);
            for(int i = 0; i < 16; i += 4) {
                uint32_t w = rd(0x11000 + 16 * t + i);
                for(int b = 0; b < 4; b++) {
                    uint32_t x = w >> (8 * b) & 0xFF;
                    if(x != 0xEE) printf(" %lu", (unsigned long)x);
                }
            }
            printf("\n");
        }
        if(polls >= 20000)
            printf("A %d hang: steps %lu, FIQs %lu then %lu, last FIQ returned to %08lx\n", e, (unsigned long)step,
                   (unsigned long)c1, (unsigned long)c2, (unsigned long)lr);
    }
    printf("A done\n");
    fwrite(out_buf, 1, out_len, stdout);
    fflush(stdout);
    thd_sleep(500);
    arch_reboot();
    return 0;
}
