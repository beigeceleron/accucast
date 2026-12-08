/* arm_fiq_pulse: how long after a request the sound CPU's FIQ line can be caught (arm.S).
 *  P <k> <in the window, four tries> <in the 64 NOPs after, four tries>
 * k: NOPs (8 audio clocks each) between the SCIPD write and unmasking FIQ for 4 NOPs.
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

/* Buffered: dcload's console takes a round trip a call. */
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
    for(int i = 0; i < 0x200; i++) wr(0x3000 + 4 * i, 0xEEEEEEEE);
    wr(0x2200, 0);
    drain();
    hold(0);
    int polls = 0;
    while(rd(0x2200) == 0 && polls < 400000) polls++;
    hold(1);
    quiet();
    if(polls >= 400000) printf("P hang\n");
    for(int k = 0; k < 256; k++) {
        uint32_t a = rd(0x3000 + 4 * k), b = rd(0x3400 + 4 * k);
        printf("P %d %d%d%d%d %d%d%d%d\n", k, (int)(a & 0xFF), (int)(a >> 8 & 0xFF), (int)(a >> 16 & 0xFF), (int)(a >> 24),
               (int)(b & 0xFF), (int)(b >> 8 & 0xFF), (int)(b >> 16 & 0xFF), (int)(b >> 24));
    }
    printf("P done\n");
    fwrite(out_buf, 1, out_len, stdout);
    fflush(stdout);
    thd_sleep(500);
    arch_reboot();
    return 0;
}
