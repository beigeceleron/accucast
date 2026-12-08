/* slot_eg: the slot envelope (AEG), from the monitor's EG word at each sample edge after a
 * key on (arm.S). The slot plays a constant 0x4000 from SA 0x20000 (LEA 0xFFF, looped),
 * LPOFF and VOFF set so the output does not matter; each experiment's envelope words are
 * printed (its name says the same in fields). The sound CPU writes TIMA = 0x07FF (every
 * 128 samples, one count to go) with the key on, which places the chip's sample count
 * mod 128.
 *  E <exp> <description>
 *  R <exp> <+0x10> <+0x14> <+0x18> <key-off sample or -1>   the slot's words
 *  D <exp> <eg0> <di>:<deg> ...   the EG word (LP << 15 | SGC << 13 | level) at sample 0,
 *                     then each change: samples since the last change and the word's change
 *                     (hex, signed), a run of equal changes written once with *<count>;
 *                     at most 400 changes
 *  L <exp> <n> <eg>   the last sample logged and its word
 *  A <exp> <i>        the first sample whose SCIPD (as seen at its edge) has timer A's bit
 * Output goes in 2 KB pieces (dcload's console is slow: about 0.5 KB/s). Ends by rebooting
 * the console.
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)

static char out_buf[65536];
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

__asm__(".section .rodata\n.balign 4\n.global _arm_bin\n_arm_bin:\n.incbin \"arm.bin\"\n"
        ".global _arm_bin_end\n_arm_bin_end:\n.text\n");
extern const uint32_t arm_bin[], arm_bin_end[];

static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }
static void w(uint32_t off, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(REG(off)) = v; }
static uint32_t rram(uint32_t a) { drain(); nwr = 0; return R32(ARAM(a)); }

enum { CONST16, RAMP16, RAND16, RAMP8 };
struct exp {
    const char *what;
    int data, value;           /* waveform and its parameter */
    int n, k, delay;           /* samples, key-off sample (-1 none), delay passes */
    int nregs;
    struct { uint8_t off; uint16_t v; } regs[6];   /* changes to the defaults */
};

static const uint16_t defaults[18] = {
    0x0202, 0x0000, 0x0000, 0x0FFF, 0x001F, 0x0F1F, 0x0000, 0x0000, 0x00F0, 0x0000,
    0x0004, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F,
};

#define LP 0x0020   /* +0x28 bit 5: LPOFF, the filter off (Flycast; not in the manual) */
#define VO 0x0040   /* +0x28 bit 6: VOFF, attenuation off */
static const struct exp exps[] = {
    {"AR 20 D1R 0 D2R 0 KRS 0 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x001F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 1 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x041F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 2 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x081F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 3 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x0C1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 4 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x101F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 5 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x141F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 6 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x181F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 7 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x1C1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 8 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x201F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 9 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x241F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 10 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x281F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 11 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x2C1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 12 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x301F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 13 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x341F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 14 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x381F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 15 DL 0 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x3C1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 15 DL 0 RR 31 OCT -3 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x3C1F}, {0x18, 0x6800}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 15 DL 0 RR 31 OCT 2 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x3C1F}, {0x18, 0x1000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 15 DL 0 RR 31 OCT 7 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x3C1F}, {0x18, 0x3800}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 0 DL 0 RR 31 OCT -8 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x001F}, {0x18, 0x4000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 0 DL 0 RR 31 OCT 7 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x001F}, {0x18, 0x3800}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 7 DL 0 RR 31 OCT -2 FNS 0", CONST16, 0x4000, 512, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x1C1F}, {0x18, 0x7000}, {0x28, 0x0064}}},
    {"AR 1 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0001}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 2 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0002}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 3 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0003}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 4 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0004}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 5 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0005}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 6 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0006}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 7 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0007}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 8 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0008}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 9 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0009}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 10 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x000A}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 11 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x000B}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 12 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x000C}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 13 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x000D}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 14 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x000E}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 15 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x000F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 16 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0010}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 17 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0011}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 18 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0012}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 19 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0013}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 20 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0014}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 21 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0015}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 22 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0016}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 23 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0017}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 24 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0018}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 25 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x0019}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 26 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x001A}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 27 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x001B}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 28 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x001C}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 1 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x005F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 1 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x005F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 2 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x009F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 2 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x009F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 3 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x00DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 3 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x00DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 4 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x011F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 4 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x011F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 5 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x015F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 5 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x015F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 6 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x019F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 6 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x019F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 7 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x01DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 7 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x01DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 8 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x021F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 8 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x021F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 9 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x025F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 9 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x025F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 10 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x029F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 10 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x029F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 11 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x02DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 11 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x02DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 12 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x031F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 12 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x031F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 13 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x035F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 13 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x035F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 14 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x039F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 14 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x039F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 15 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x03DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 15 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 4096, -1, 0, 4, {{0x10, 0x03DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 16 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x041F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 16 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x041F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 17 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x045F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 17 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x045F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 18 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x049F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 18 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x049F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 19 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x04DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 19 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x04DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 20 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x051F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 20 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x051F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 21 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x055F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 21 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x055F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 22 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x059F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 22 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x059F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 23 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x05DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 23 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x05DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 24 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x061F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 24 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x061F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 25 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x065F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 25 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x065F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 26 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x069F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 26 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x069F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 27 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x06DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 27 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x06DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 29 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x075F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 29 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x075F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 30 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x079F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 30 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x079F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x07DF}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 200", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x07DF}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 1 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x0FDF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 4 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x27DF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 7 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 8192, -1, 0, 4, {{0x10, 0x3FDF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 10 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0x57DF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 13 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0x6FDF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 16 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0x87DF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 19 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0x9FDF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 22 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0xB7DF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 25 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0xCFDF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 28 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0xE7DF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 31 D2R 31 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 2048, -1, 0, 4, {{0x10, 0xFFDF}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 1 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 8192, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C01}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 3 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 8192, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C03}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 5 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 8192, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C05}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 7 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 8192, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C07}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 9 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 8192, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C09}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 11 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C0B}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 13 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C0D}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 15 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C0F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 17 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C11}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 19 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C13}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 21 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C15}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 23 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C17}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 25 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C19}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 27 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C1B}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 29 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C1D}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 0 D2R 0 KRS 3 DL 0 RR 31 OCT 0 FNS 0 off at 8", CONST16, 0x4000, 2048, 8, 0, 4, {{0x10, 0x001F}, {0x14, 0x0C1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 1 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0C3F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 2 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0C5F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 4 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0C9F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 8 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0D1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 16 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0E1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 30 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0FDF}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 28 D2R 0 KRS 3 DL 31 RR 31 OCT 0 FNS 0", CONST16, 0x4000, 1024, -1, 0, 4, {{0x10, 0x071F}, {0x14, 0x0FFF}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 12 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0 LPSLNK LSA 10", CONST16, 0x4000, 1024, -1, 0, 5, {{0x10, 0x000C}, {0x14, 0x4F1F}, {0x18, 0x0000}, {0x08, 0x000A}, {0x28, 0x0064}}},
    {"AR 12 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0 LPSLNK LSA 40", CONST16, 0x4000, 1024, -1, 0, 5, {{0x10, 0x000C}, {0x14, 0x4F1F}, {0x18, 0x0000}, {0x08, 0x0028}, {0x28, 0x0064}}},
    {"AR 12 D1R 0 D2R 0 KRS 3 DL 24 RR 31 OCT 0 FNS 0 LPSLNK LSA 100", CONST16, 0x4000, 1024, -1, 0, 5, {{0x10, 0x000C}, {0x14, 0x4F1F}, {0x18, 0x0000}, {0x08, 0x0064}, {0x28, 0x0064}}},
    {"AR 12 D1R 0 D2R 0 KRS 3 DL 0 RR 24 OCT 0 FNS 0 off at 40", CONST16, 0x4000, 1024, 40, 0, 4, {{0x10, 0x000C}, {0x14, 0x0C18}, {0x18, 0x0000}, {0x28, 0x0064}}},
    {"AR 31 D1R 20 D2R 0 KRS 3 DL 0 RR 24 OCT 0 FNS 0 off at 100", CONST16, 0x4000, 2048, 100, 0, 4, {{0x10, 0x051F}, {0x14, 0x0C18}, {0x18, 0x0000}, {0x28, 0x0064}}},
};
#define TL_SWEEP 1  /* then: TL 0-255 and IMXL 0-15, steady values (LPOFF) */

static uint32_t lcg = 12345;
static void data(int mode, int value) {
    for(int i = 0; i < 0x1000; i++) {
        uint32_t two;
        if(mode == CONST16) two = (uint32_t)(value & 0xFFFF) * 0x10001;
        else if(mode == RAMP16) {
            uint32_t a = (uint32_t)((2 * i) * 0x101) & 0xFFFF, b = (uint32_t)((2 * i + 1) * 0x101) & 0xFFFF;
            two = a | b << 16;
        } else if(mode == RAND16) {
            lcg = lcg * 1103515245 + 12345; uint32_t a = lcg >> 16;
            lcg = lcg * 1103515245 + 12345; uint32_t b = lcg >> 16;
            two = a | b << 16;
        } else {
            two = 0;
            for(int j = 0; j < 4; j++) two |= (uint32_t)((4 * i + j) * 5 & 0xFF) << (8 * j);
        }
        wr(0x20000 + 4 * i, two);
    }
    drain();
}

int main(void) {
    spu_disable();
    drain();
    uint32_t rst = R32(REG(0x2C00)) & ~1u;
    drain();
    w(0x2C00, rst | 1); drain();
    w(0x2800, 0); drain();
    w(0x289C, 0); w(0x28B4, 0); drain();
    for(const uint32_t *p = arm_bin; p < arm_bin_end; p++) wr(4 * (p - arm_bin), *p);
    drain();
    int have = -1, have_v = -1;
    static struct exp sweep;
    unsigned nexp = sizeof exps / sizeof *exps;
    for(unsigned e = 0; e < nexp; e++) {
        const struct exp *x = &exps[e < nexp ? e : 0];
        int steady = 0;
        if(e >= nexp) {
            unsigned j = e - nexp;
            sweep = (struct exp){"sweep", CONST16, 0x4000, 4, -1, 0, 2, {{0x28, 0x0004 | LP}, {0x20, 0x00F0}}};
            if(j < 256) sweep.regs[0].v = (uint16_t)(j << 8 | 0x0004 | LP);
            else sweep.regs[1].v = (uint16_t)((j - 256) << 4);
            x = &sweep;
            steady = 1;
        }
        for(int s = 0; s < 64; s++) w(0x80 * s, 0);
        w(0, 0x8000);
        drain();
        if(x->data != have || x->value != have_v) {
            lcg = 12345;
            data(x->data, x->value);
            have = x->data;
            have_v = x->value;
        }
        thd_sleep(5);
        uint16_t r[18];
        for(int i = 0; i < 18; i++) r[i] = defaults[i];
        for(int i = 0; i < x->nregs; i++) r[x->regs[i].off / 4] = x->regs[i].v;
        for(int i = 1; i < 18; i++) w(4 * i, r[i]);
        w(0, r[0]);
        drain();
        wr(0x10000, 0);
        wr(0x10004, 0xC000 | r[0]);
        wr(0x10008, x->n);
        wr(0x1000C, (uint32_t)x->k);
        wr(0x10010, 0x8000 | r[0]);
        wr(0x10014, x->delay);
        wr(0x10018, 0x07FF);
        wr(0x10200, 0);
        drain();
        w(0x2C00, rst); drain();
        uint32_t c0 = CYC;
        while(rram(0x10200) != 1 && CYC - c0 < (1u << 26)) {}
        w(0x2C00, rst | 1); drain();
        if(steady) {
            unsigned j = e - nexp;
            printf("S %s %d %08lx\n", j < 256 ? "TL" : "IMXL", j < 256 ? j : j - 256, (unsigned long)rram(0x11000 + 8 * (x->n - 1)));
            if(out_len > 4096) out_flush();
            continue;
        }
        printf("E %d %s\n", e, x->what);
        printf("R %d %04x %04x %04x %d\n", e, r[4], r[5], r[6], x->k);
        /* D <exp> <eg at 0> then each change as <samples since the last>:<eg - eg before>
         * (hex, signed), a run of equal ones as *<count>; at most 400 changes. */
        printf("D %d %lx", e, (unsigned long)(rram(0x40004) & 0xFFFF));
        uint32_t last = rram(0x40004) & 0xFFFF;
        int at = 0, changes = 0, pdi = -1, pdl = 0, run = 0;
        for(int i = 1; i < x->n && changes < 400; i++) {
            uint32_t eg = rram(0x40004 + 8 * i) & 0xFFFF;
            if(eg == last) continue;
            int di = i - at, dl = (int)eg - (int)last;
            if(di == pdi && dl == pdl) run++;
            else {
                if(run > 1) printf("*%d", run);
                printf(" %x:%s%x", di, dl < 0 ? "-" : "", dl < 0 ? -dl : dl);
                pdi = di; pdl = dl; run = 1;
            }
            at = i; last = eg; changes++;
        }
        if(run > 1) printf("*%d", run);
        printf("\n");
        printf("L %d %d %lx\n", e, x->n - 1, (unsigned long)(rram(0x40004 + 8 * (x->n - 1)) & 0xFFFF));
        for(int i = 0; i < x->n && i < 200; i++)
            if(rram(0x40000 + 8 * i) & 0x40) { printf("A %d %d\n", e, i); break; }
        if(out_len > 2048) out_flush();
        continue;
        out_flush();
    }
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
