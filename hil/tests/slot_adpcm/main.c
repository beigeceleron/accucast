/* slot_adpcm: ADPCM at loop points and ends, ADPCM's pitch, and noise (SSCTL), with
 * slot_trace's sound CPU side and output: the slot's MIXS0, CA and EG each sample after a
 * key on, LPOFF and VOFF set. The data is slot_trace's random words, read as ADPCM
 * nibbles (PCMS 2) unless the experiment says otherwise; the last ones are PCMS 3.
 *  X <exp> <i> <mixs> <ca> <eg>   sample i: MIXS0 high << 16 | low, CA, EG word (hex)
 *  E <exp> <description>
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

enum { CONST16, RAMP16, RAND16, RAMP8, SMALL4 };
struct exp {
    const char *what;
    int data, value;           /* waveform and its parameter */
    int n, k, delay;           /* samples, key-off sample (-1 none), delay passes */
    int nregs;
    struct { uint8_t off; uint16_t v; } regs[7];   /* changes to the defaults */
};

static const uint16_t defaults[18] = {
    0x0202, 0x0000, 0x0000, 0x0FFF, 0x001F, 0x0F1F, 0x0000, 0x0000, 0x00F0, 0x0000,
    0x0004, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F,
};

#define LP 0x0020   /* +0x28 bit 5: LPOFF */
#define VO 0x0040   /* +0x28 bit 6: VOFF */
static const struct exp exps[] = {
    {"adpcm loop LSA 16 LEA 48", RAND16, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 0x0010}, {0x0C, 0x0030}}},
    {"adpcm loop LSA 0 LEA 32", RAND16, 0, 120, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 0x0000}, {0x0C, 0x0020}}},
    {"adpcm loop LSA 17 LEA 49", RAND16, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 0x0011}, {0x0C, 0x0031}}},
    {"adpcm loop LSA 16 LEA 48 FNS 155", RAND16, 0, 160, -1, 0, 5, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 0x0010}, {0x0C, 0x0030}, {0x18, 0x0155}}},
    {"adpcm loop LSA 16 LEA 48 OCT 1", RAND16, 0, 120, -1, 0, 5, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 0x0010}, {0x0C, 0x0030}, {0x18, 0x0800}}},
    {"adpcm loop LSA 31 LEA 32", RAND16, 0, 64, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 0x001F}, {0x0C, 0x0020}}},
    {"adpcm loop LSA 40 LEA 41", RAND16, 0, 80, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 0x0028}, {0x0C, 0x0029}}},
    {"adpcm end LEA 40", RAND16, 0, 64, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0102}, {0x0C, 0x0028}}},
    {"adpcm OCT 1", RAND16, 0, 48, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0302}, {0x18, 0x0800}}},
    {"adpcm OCT 2", RAND16, 0, 48, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0302}, {0x18, 0x1000}}},
    {"adpcm OCT 2 FNS 80", RAND16, 0, 48, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0302}, {0x18, 0x1080}}},
    {"adpcm OCT 3", RAND16, 0, 48, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0302}, {0x18, 0x1800}}},
    {"adpcm OCT -1", RAND16, 0, 48, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0302}, {0x18, 0x7800}}},
    {"pcm16 loop LSA 16 LEA 48", RAND16, 0, 120, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0202}, {0x08, 0x0010}, {0x0C, 0x0030}}},
    {"noise PCMS 0", RAND16, 0, 48, -1, 0, 2, {{0x28, 0x0064}, {0x00, 0x0602}}},
    {"noise PCMS 1", RAND16, 0, 48, -1, 0, 2, {{0x28, 0x0064}, {0x00, 0x0682}}},
    {"noise PCMS 2", RAND16, 0, 48, -1, 0, 2, {{0x28, 0x0064}, {0x00, 0x0702}}},
    {"noise PCMS 0 OCT 1", RAND16, 0, 48, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0602}, {0x18, 0x0800}}},
    /* PCMS 3, which the manual calls "use prohibited" and the boot ROM streams its sound in. */
    {"adpcm PCMS 3 loop LSA 16 LEA 48", RAND16, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0010}, {0x0C, 0x0030}}},
    {"adpcm PCMS 3 loop LSA 0 LEA 32", RAND16, 0, 120, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0000}, {0x0C, 0x0020}}},
    {"adpcm PCMS 3 loop LSA 17 LEA 49", RAND16, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0011}, {0x0C, 0x0031}}},
    {"adpcm PCMS 3 end LEA 40", RAND16, 0, 64, -1, 0, 3, {{0x28, 0x0064}, {0x00, 0x0182}, {0x0C, 0x0028}}},
    {"adpcm PCMS 3", RAND16, 0, 48, -1, 0, 2, {{0x28, 0x0064}, {0x00, 0x0382}}},
    {"adpcm PCMS 3 loop LSA 1 LEA 33", RAND16, 0, 120, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0001}, {0x0C, 0x0021}}},
    {"adpcm PCMS 3 loop LSA 5 LEA 21", RAND16, 0, 120, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0005}, {0x0C, 0x0015}}},
    {"adpcm PCMS 3 loop LSA 16 LEA 49", RAND16, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0010}, {0x0C, 0x0031}}},
    {"adpcm PCMS 3 loop LSA 17 LEA 48", RAND16, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0011}, {0x0C, 0x0030}}},
    {"adpcm PCMS 3 loop LSA 31 LEA 32", RAND16, 0, 64, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x001F}, {0x0C, 0x0020}}},
    {"adpcm PCMS 3 loop LSA 40 LEA 41", RAND16, 0, 80, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0028}, {0x0C, 0x0029}}},
    {"adpcm PCMS 3 loop LSA 16 LEA 48 OCT 1", RAND16, 0, 120, -1, 0, 5, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0010}, {0x0C, 0x0030}, {0x18, 0x0800}}},
    {"adpcm PCMS 3 loop LSA 17 LEA 49 OCT 1", RAND16, 0, 120, -1, 0, 5, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0011}, {0x0C, 0x0031}, {0x18, 0x0800}}},
    {"adpcm PCMS 3 loop LSA 16 LEA 48 FNS 155", RAND16, 0, 160, -1, 0, 5, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0010}, {0x0C, 0x0030}, {0x18, 0x0155}}},
    {"adpcm PCMS 3 loop LSA 3 LEA 11", RAND16, 0, 120, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, 0x0003}, {0x0C, 0x000B}}},
    /* The same loops on data that stays far from full scale, so the state a loop goes on
     * from can be read from the output. */
#define S3(lsa, lea, n) {"small PCMS 3 loop LSA " #lsa " LEA " #lea, SMALL4, 0, n, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0382}, {0x08, lsa}, {0x0C, lea}}}
    S3(16, 48, 160), S3(17, 49, 160), S3(16, 49, 160), S3(17, 48, 160), S3(0, 32, 120), S3(1, 33, 120),
    S3(5, 21, 120), S3(40, 41, 80), S3(31, 32, 64), S3(3, 11, 120), S3(2, 10, 120), S3(4, 12, 120),
    S3(0, 8, 120), S3(1, 9, 120), S3(6, 14, 120), S3(7, 15, 120),
    {"small PCMS 2 loop LSA 16 LEA 48", SMALL4, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 16}, {0x0C, 48}}},
    {"small PCMS 2 loop LSA 17 LEA 49", SMALL4, 0, 160, -1, 0, 4, {{0x28, 0x0064}, {0x00, 0x0302}, {0x08, 17}, {0x0C, 49}}},
};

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
        } else if(mode == SMALL4) {
            /* ADPCM nibbles that keep the decoder far from full scale: random sign and
             * magnitude bits 0-1, bit 2 (the step's growth) on every seventh nibble. */
            two = 0;
            for(int j = 0; j < 8; j++) {
                lcg = lcg * 1103515245 + 12345;
                uint32_t nb = (lcg >> 16) & 0xB;
                if((8 * i + j) % 7 == 3) nb |= 4;
                two |= nb << (4 * j);
            }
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
    unsigned nexp = sizeof exps / sizeof *exps;
    for(unsigned e = 0; e < nexp; e++) {
        const struct exp *x = &exps[e < nexp ? e : 0];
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
