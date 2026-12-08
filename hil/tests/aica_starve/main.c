/* aica_starve: arm_contend's load 11 (64 slots playing and a DSP program reading sound RAM on
 * all 64 odd steps) hangs the console: the sound CPU's loop never ends, and the next setup
 * never returns. This finds which side starves.
 *  Phase 1, the sound CPU held in reset throughout, load 11 on: the SH-4 makes 1000 of
 *  each access, a marker before each kind:  M <what>  then  S <what> <cycles>
 *  (register read, register write, sound RAM read, sound RAM write).
 *  Phase 2: 64 slots plus a DSP reading on k odd steps, k = 8, 16, ... 64, ascending; the
 *  sound CPU's empty loop (arm.S test 0) once per load:  B <k> <cycles>  (2^27 = gave up).
 * `make OBSERVE="-DSKIP_PHASE1"` runs phase 2 alone. Ends by rebooting, if it gets there. */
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

static const int tests[] = {0, 2, 14, 17, 24, 30, 31};
static const char *tnames[] = {"base", "add_imm", "ldr", "str", "ldm8", "ldr_reg", "str_reg"};
#define NT (int)(sizeof tests / sizeof tests[0])
#define NLOAD 12
#ifndef FIRST_LOAD
#define FIRST_LOAD 0
#endif
#ifndef LAST_LOAD
#define LAST_LOAD (NLOAD - 1)
#endif
#ifndef REPS
#define REPS 3
#endif

static char out_buf[4096];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
static void out_flush(void) {
    for(int i = 0; i < out_len; i += 2048) {
        int n = out_len - i < 2048 ? out_len - i : 2048;
        fwrite(out_buf + i, 1, n, stdout);
        fflush(stdout);
    }
    out_len = 0;
}
static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }
static void w(uint32_t off, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(REG(off)) = v; }

static void hold(int h) {
    drain();
    uint32_t v = R32(REG(0x2C00));
    R32(REG(0x2C00)) = (v & ~1u) | (h ? 1u : 0u);
    drain();
}

static void quiet(void) {
    for(int i = 0; i < 512; i++) w(0x3400 + 4 * i, 0);
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
}

/* Key on `n` slots playing format `fmt`. */
static void slots(int n, int fmt) {
    static const uint16_t sl[18] = {0x0202, 0, 0, 0x0FFF, 0x001F, 0x0F1F, 0, 0, 0x0000, 0,
                                    0x0064, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F};
    for(int s = 0; s < n; s++) {
        uint32_t base = 0x80u * s;
        for(int i = 1; i < 18; i++) w(base + 4 * i, sl[i]);
        w(base, 0x4202 | fmt << 7);
    }
    drain();
    w(0, 0xC202 | fmt << 7);
    drain();
}

/* A DSP program reading (or writing) sound RAM on `n` odd steps. */
static void dsp(int n, int write) {
    for(int s = 0; s < 128; s++) for(int k = 0; k < 4; k++) w(0x3400 + 16 * s + 4 * k, 0);
    for(int i = 0; i < n; i++) w(0x3408 + 16 * (2 * i + 1), write ? 0xC000 : 0xA000);
    drain();
}

static void load(int l) {
    quiet();
    switch(l) {
    case 1: slots(1, 0); break;
    case 2: slots(8, 0); break;
    case 3: slots(16, 0); break;
    case 4: slots(32, 0); break;
    case 5: slots(64, 0); break;
    case 6: slots(64, 1); break;
    case 7: slots(64, 2); break;
    case 8: dsp(16, 0); break;
    case 9: dsp(64, 0); break;
    case 10: dsp(64, 1); break;
    case 11:
        printf("M dsp\n"); out_flush();
        dsp(64, 0);
        printf("M slots\n"); out_flush();
        slots(64, 0);
        printf("M slots on\n"); out_flush();
        break;
    }
    thd_sleep(5);
    printf("M loaded\n"); out_flush();
}

int main(void) {
    spu_disable();
    hold(1);
    R32(REG(0x289C)) = 0;
    R32(REG(0x28B4)) = 0;
    R32(REG(0x28BC)) = 0x7FF;
    drain();
    w(0x2804, 0x100000 >> 11);
    for(int i = 0; i < 64; i++) w(0x3200 + 4 * i, 0x100 * i);
    for(int i = 0; i < 128; i++) w(0x3000 + 4 * i, 0);
    for(uint32_t a = 0; a < 0x2000; a += 4) wr(0x20000 + a, 0x12345678);
    drain();
    for(const uint32_t *p = arm_bin; p < arm_bin_end; p++) wr(4 * (p - arm_bin), *p);
    drain();
#ifndef SKIP_PHASE1
    /* Phase 1. */
    printf("M load\n"); out_flush();
    quiet();
    dsp(64, 0);
    slots(64, 0);
    thd_sleep(5);
    static const char *what[4] = {"reg_read", "reg_write", "ram_read", "ram_write"};
    for(int k = 0; k < 4; k++) {
        printf("M %s\n", what[k]); out_flush();
        volatile uint32_t sink = 0;
        uint32_t c0 = CYC;
        for(int i = 0; i < 1000; i++) {
            switch(k) {
            case 0: drain(); sink += R32(REG(0x2800)); break;
            case 1: w(0x3000, 0); break;
            case 2: drain(); sink += R32(ARAM(0x30000 + 4 * (i & 63))); break;
            case 3: wr(0x30000 + 4 * (i & 63), i); break;
            }
        }
        drain();
        printf("S %s %lu\n", what[k], (unsigned long)(CYC - c0)); out_flush();
        (void)sink;
    }
    quiet();
#endif
    /* Phase 2. */
    for(int k = 8; k <= 64; k += 8) {
        printf("M k %d\n", k); out_flush();
        quiet();
        dsp(k, 0);
        slots(64, 0);
        thd_sleep(5);
        wr(0x1F00, 0);
        drain();
        int old = irq_disable();
        R32(REG(0x28B4)) = 0x20;
        drain();
        uint32_t v = R32(REG(0x2C00)) & ~1u;
        drain();
        uint32_t c0 = CYC, c1;
        R32(REG(0x2C00)) = v;
        while(!(ISTEXT & 2) && (c1 = CYC) - c0 < (1u << 27)) {}
        c1 = CYC;
        R32(REG(0x2C00)) = v | 1;
        R32(REG(0x28B4)) = 0;
        R32(REG(0x28BC)) = 0x20;
        drain();
        uint32_t c2 = CYC;
        while((ISTEXT & 2) && CYC - c2 < (1u << 24)) {}
        irq_restore(old);
        printf("B %d %lu\n", k, (unsigned long)(c1 - c0)); out_flush();
    }
    quiet();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
