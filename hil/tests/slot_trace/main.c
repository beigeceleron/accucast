/* slot_trace: one slot's output and state, sample by sample, after a key on.
 * The sound CPU (arm.S) keys the slot on just after a sample edge and at each of the next
 * N edges reads MIXS0 (high and low words), CA and EG/LP/SGC (MSLC = the slot), D loop
 * passes after it sees the edge; at edge K it keys the slot off. MVOL and DISDL are 0.
 *
 * Unless an experiment says otherwise the slot (0) plays 16-bit PCM from SA 0x20000,
 * forward loop LSA 0 LEA 0xFFF, OCT 0 FNS 0, AR 31, D1R D2R 0, DL 0, RR 31, KRS 0xF, TL 0,
 * IMXL 15 to MIXS0, Q 4, FLV0-4 0x1FF8, FEG rates 31, LFO off.
 *
 *  X <exp> <i> <mixs> <ca> <eg>   sample i: MIXS0 high << 16 | low, CA, EG word (hex)
 *  E <exp> <description>
 *  S TL <tl> <mixs> / S IMXL <imxl> <mixs>   the value at the 4th sample, LPOFF, TL or IMXL
 *     swept (the others 0 and 15)
 * Ends by rebooting the console.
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
    {"const 4000", CONST16, 0x4000, 40, -1, 0, 0, {}},
    {"const 4000 LPOFF", CONST16, 0x4000, 12, -1, 0, 1, {{0x28, 0x0004 | LP}}},
    {"const 4000 LPOFF VOFF", CONST16, 0x4000, 12, -1, 0, 1, {{0x28, 0x0004 | LP | VO}}},
    {"const 4000 VOFF", CONST16, 0x4000, 12, -1, 0, 1, {{0x28, 0x0004 | VO}}},
    {"const 7fff LPOFF", CONST16, 0x7FFF, 8, -1, 0, 1, {{0x28, 0x0004 | LP}}},
    {"const 8000 LPOFF", CONST16, 0x8000, 8, -1, 0, 1, {{0x28, 0x0004 | LP}}},
    {"const 0001 LPOFF", CONST16, 0x0001, 8, -1, 0, 1, {{0x28, 0x0004 | LP}}},
    {"const ffff LPOFF", CONST16, 0xFFFF, 8, -1, 0, 1, {{0x28, 0x0004 | LP}}},
    {"const 1234 LPOFF", CONST16, 0x1234, 8, -1, 0, 1, {{0x28, 0x0004 | LP}}},
    {"const 7fff LPOFF VOFF", CONST16, 0x7FFF, 8, -1, 0, 1, {{0x28, 0x0004 | LP | VO}}},
    {"const 8000 LPOFF VOFF", CONST16, 0x8000, 8, -1, 0, 1, {{0x28, 0x0004 | LP | VO}}},
    {"const 0001 LPOFF VOFF", CONST16, 0x0001, 8, -1, 0, 1, {{0x28, 0x0004 | LP | VO}}},
    {"const ffff LPOFF VOFF", CONST16, 0xFFFF, 8, -1, 0, 1, {{0x28, 0x0004 | LP | VO}}},
    {"rand16 LPOFF VOFF", RAND16, 0, 40, -1, 0, 1, {{0x28, 0x0004 | LP | VO}}},
    {"rand16 LPOFF", RAND16, 0, 24, -1, 0, 1, {{0x28, 0x0004 | LP}}},
    {"rand16 LPOFF VOFF FNS 200", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x18, 0x0200}}},
    {"rand16 LPOFF VOFF FNS 155", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x18, 0x0155}}},
    {"rand16 LPOFF VOFF FNS 3ff", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x18, 0x03FF}}},
    {"rand16 LPOFF VOFF OCT -1", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x18, 0x7800}}},
    {"rand16 LPOFF VOFF OCT -3 FNS 123", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x18, 0x6923}}},
    {"rand16 LPOFF VOFF OCT 1", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x18, 0x0800}}},
    {"rand16 LPOFF VOFF OCT 2 FNS 80", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x18, 0x1080}}},
    {"rand8 LPOFF VOFF PCMS 1", RAND16, 0, 40, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x00, 0x0282}}},
    {"rand8 LPOFF VOFF PCMS 1 FNS 155", RAND16, 0, 40, -1, 0, 3, {{0x28, 0x0004 | LP | VO}, {0x00, 0x0282}, {0x18, 0x0155}}},
    {"adpcm LPOFF VOFF PCMS 2", RAND16, 0, 64, -1, 0, 2, {{0x28, 0x0004 | LP | VO}, {0x00, 0x0302}}},
    {"adpcm LPOFF VOFF PCMS 2 FNS 155", RAND16, 0, 64, -1, 0, 3, {{0x28, 0x0004 | LP | VO}, {0x00, 0x0302}, {0x18, 0x0155}}},
    {"filter FLV 1000 Q 4", CONST16, 0x4000, 24, -1, 0, 6, {{0x2C, 0x1000}, {0x30, 0x1000}, {0x34, 0x1000}, {0x38, 0x1000}, {0x3C, 0x1000}}},
    {"filter FLV 0800 Q 4", CONST16, 0x4000, 24, -1, 0, 6, {{0x2C, 0x0800}, {0x30, 0x0800}, {0x34, 0x0800}, {0x38, 0x0800}, {0x3C, 0x0800}}},
    {"filter FLV 1ff8 Q 0", CONST16, 0x4000, 24, -1, 0, 1, {{0x28, 0x0000}}},
    {"filter FLV 1ff8 Q 10", CONST16, 0x4000, 24, -1, 0, 1, {{0x28, 0x0010}}},
    {"filter FLV 1ff8 Q 1f", CONST16, 0x4000, 24, -1, 0, 1, {{0x28, 0x001F}}},
    {"filter rand16 FLV 1ff8 Q 4 VOFF", RAND16, 0, 40, -1, 0, 1, {{0x28, 0x0004 | VO}}},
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
    for(unsigned e = 0; e < nexp + 256 + 16; e++) {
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
        for(int i = 0; i < x->n; i++)
            printf("X %d %d %08lx %lx %lx\n", e, i, (unsigned long)rram(0x11000 + 8 * i),
                   (unsigned long)(rram(0x11004 + 8 * i) >> 16), (unsigned long)(rram(0x11004 + 8 * i) & 0xFFFF));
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
