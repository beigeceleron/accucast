/* arm_timing: how long the sound CPU (ARM7DI) takes over each kind of instruction, in
 * SH-4 cycles, the slots and DSP idle and the SH-4 off the G2 bus while it runs.
 *  T <n> <name> <rep> <cycles>   from the write releasing the CPU from reset until SB_ISTEXT
 *        bit 1 shows its MCIPD bit 5 (arm.S: 4096 loops of 16 copies of the instruction)
 * Per instruction: (cycles - base's) / 65536. Three runs of each.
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

__asm__(".section .rodata\n.balign 4\n.global _arm_bin\n_arm_bin:\n.incbin \"arm.bin\"\n"
        ".global _arm_bin_end\n_arm_bin_end:\n.text\n");
extern const uint32_t arm_bin[], arm_bin_end[];

static const char *names[] = {
    "base", "mov_reg", "add_imm", "add_lsl_imm", "add_lsl_reg", "cond_fail",
    "mul_1", "mul_7", "mul_ff", "mul_ffff", "mul_ffffff", "mul_neg1", "mla_1", "mla_ffff",
    "ldr", "ldr_next", "ldrb", "str", "str_next", "strb", "ldr_far",
    "ldm1", "ldm2", "ldm4", "ldm8", "stm1", "stm2", "stm4", "stm8", "swp",
    "ldr_reg", "str_reg", "b", "bl", "add_pc", "mrs", "msr", "ldr_pc",
};
#define TESTS (int)(sizeof names / sizeof names[0])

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
    for(int rep = 0; rep < 3; rep++)
        for(int n = 0; n < TESTS; n++) {
            wr(0x1F00, n);
            drain();
            int old = irq_disable();
            R32(REG(0x28B4)) = 0x20; /* MCIEB: the CPU's interrupt to the SH-4 */
            drain();
            uint32_t v = R32(REG(0x2C00)) & ~1u;
            drain();
            uint32_t c0 = CYC, c1;
            R32(REG(0x2C00)) = v;
            while(!(ISTEXT & 2) && (c1 = CYC) - c0 < (1u << 30)) {}
            c1 = CYC;
            R32(REG(0x2C00)) = v | 1;
            R32(REG(0x28B4)) = 0;
            R32(REG(0x28BC)) = 0x20;
            drain();
            uint32_t c2 = CYC;
            while((ISTEXT & 2) && CYC - c2 < (1u << 24)) {}
            irq_restore(old);
            printf("T %d %s %d %lu\n", n, names[n], rep, (unsigned long)(c1 - c0));
        }
    printf("T done\n");
    return 0;
}
