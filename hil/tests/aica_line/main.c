/* aica_line: how long the AICA's interrupt line to the SH-4 takes to show in SB_ISTEXT
 * bit 1, the SH-4 off the G2 bus while it waits.
 *  U <k> <rep> <rise> <fall>
 * rise: cycles from the write releasing the sound CPU (ARMRST) until ISTEXT bit 1 is set;
 *       the CPU runs k NOPs (8 audio clocks each, 8.83 SH-4 cycles a clock) and then sets
 *       MCIPD bit 5 (arm.S), MCIEB bit 5 set.
 * fall: cycles from an MCIRE write clearing it until ISTEXT bit 1 is clear.
 * Ends by rebooting the console (see arm_irq).
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define ISTEXT R32(0xA05F6904u)
#define CYC R32(0xFF100008u)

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

int main(void) {
    spu_disable();
    drain();
    uint32_t rst = R32(REG(0x2C00)) & ~1u;
    drain();
    R32(REG(0x2C00)) = rst | 1; drain();
    R32(REG(0x289C)) = 0; drain();
    R32(REG(0x28B4)) = 0; drain();
    R32(REG(0x28BC)) = 0x7FF; drain();
    for(const uint32_t *p = arm_bin; p < arm_bin_end; p++) wr(4 * (p - arm_bin), *p);
    drain();
    for(int rep = 0; rep < 4; rep++)
        for(int k = 0; k < 8; k++) {
            wr(0x10000, k);
            drain();
            int old = irq_disable();
            R32(REG(0x28BC)) = 0x20; drain();
            R32(REG(0x28B4)) = 0x20; drain();
            uint32_t c0 = CYC, c1, c2, c3;
            R32(REG(0x2C00)) = rst;
            while(!(ISTEXT & 2) && CYC - c0 < (1u << 24)) {}
            c1 = CYC;
            c2 = CYC;
            R32(REG(0x28BC)) = 0x20;
            while((ISTEXT & 2) && CYC - c2 < (1u << 24)) {}
            c3 = CYC;
            R32(REG(0x2C00)) = rst | 1; drain();
            R32(REG(0x28B4)) = 0; drain();
            R32(REG(0x28BC)) = 0x7FF; drain();
            irq_restore(old);
            printf("U %d %d %lu %lu\n", k, rep, (unsigned long)(c1 - c0), (unsigned long)(c3 - c2));
        }
    printf("U done\n");
    fwrite(out_buf, 1, out_len, stdout);
    fflush(stdout);
    thd_sleep(500);
    arch_reboot();
    return 0;
}
